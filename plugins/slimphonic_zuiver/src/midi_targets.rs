//! The MIDI rule of plan 2.6 as a state machine with no audio in it: played notes become the
//! correction's target set, released notes linger for Linger milliseconds, Latch holds the last
//! chord. Driven by note events, each block's transport and the frames rendered; it answers
//! `(attract, keep)` pitch-class masks for any frame near "now".
//!
//! Time is the frames rendered, so a linger is plain time and never follows the tempo. A
//! linger is judged only by that count (an entry is never pruned), so what an estimate sees
//! depends on the events applied before it and on its own frame, never on how the host cut
//! blocks or the engine cut chunks. The transport is read only for stop, start and seek.

use clap_plugin_support::{HostTransport, NoteEvent, NoteMatch};

/// The tempo without a usable one, for the seek check's expected position.
const FALLBACK_BPM: f64 = 120.0;
/// Linger's range in milliseconds; values from `LATCH_FROM_MS` read "Latch" (the parameter's
/// top, with the text's tolerance).
pub const LINGER_MAX_MS: f64 = 2000.0;
pub const LINGER_DEFAULT_MS: f64 = 250.0;
pub const LATCH_FROM_MS: f64 = 1990.0;
/// Latch: keys released this close together (milliseconds) latch as one chord.
const LATCH_CHORD_MS: f64 = 50.0;
/// A song position within this many beats of where the last block ended is "the expected
/// advance" (host rounding, a tempo ramp inside a block), and within it of a loop's start a
/// backward jump is a wrap.
const POSITION_TOLERANCE_BEATS: f64 = 1.0 / 16.0;
const CHANNELS: usize = 16;

fn class_bit(key: u32) -> u16 {
    1 << (key % 12)
}

/// What the panel shows: the held and latched classes (bit 0 = C), and for each class the
/// share of its linger time left, 0..=1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MidiReadout {
    pub held: u16,
    pub latched: u16,
    pub lingering: [f32; 12],
}

pub struct MidiTargets {
    sample_rate: f64,
    /// Held keys per channel, one bit per key.
    keys: [u128; CHANNELS],
    /// Held keys per pitch class: a class is held while any octave or channel holds it.
    counts: [u16; 12],
    held: u16,
    held_total: u32,
    /// Classes released and not pressed since; whether one still lingers is the frame count's
    /// call.
    lingering: u16,
    /// The frame each class was released at.
    release_frame: [u64; 12],
    /// Latch: the classes released since the last latch, whose `release_frame` says when.
    recent: u16,
    latched: u16,

    midi_on: bool,
    linger_ms: f64,

    /// The frames rendered since the last reset: the next frame to render.
    frames: u64,

    was_playing: bool,
    /// Where the last block should have ended, in beats, while it played with a timeline.
    expected_pos: Option<f64>,
    /// A stop, start or seek was seen: `end_block` clears lingering and latched.
    clear_at_end: bool,
}

impl MidiTargets {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            sample_rate: sample_rate.max(1.0),
            keys: [0; CHANNELS],
            counts: [0; 12],
            held: 0,
            held_total: 0,
            lingering: 0,
            release_frame: [0; 12],
            recent: 0,
            latched: 0,
            midi_on: true,
            linger_ms: LINGER_DEFAULT_MS,
            frames: 0,
            was_playing: false,
            expected_pos: None,
            clear_at_end: false,
        }
    }

    /// Back to a new machine: held notes too (a host `reset` is a flush of everything).
    pub fn reset(&mut self) {
        *self = Self::new(self.sample_rate);
    }

    /// `LATCH_CHORD_MS` in frames.
    fn chord_window(&self) -> f64 {
        LATCH_CHORD_MS / 1000.0 * self.sample_rate
    }

    fn latch(&self) -> bool {
        self.linger_ms >= LATCH_FROM_MS
    }

    /// The linger time in frames (0 in Latch, which lingers nothing).
    fn linger_frames(&self) -> f64 {
        if self.latch() {
            0.0
        } else {
            self.linger_ms * self.sample_rate / 1000.0
        }
    }

    /// The MIDI switch and Linger as they are now (call before each note and chunk; a
    /// parameter changes at its own frame). Switching Off clears lingering and latched; a
    /// switch into Latch ends lingering, one out of it ends the latch.
    pub fn set_params(&mut self, midi_on: bool, linger_ms: f64) {
        self.midi_on = midi_on;
        self.linger_ms = if linger_ms.is_finite() {
            linger_ms.clamp(0.0, LINGER_MAX_MS)
        } else {
            LINGER_DEFAULT_MS
        };
        if !midi_on || self.latch() {
            self.lingering = 0;
        }
        if !midi_on || !self.latch() {
            self.latched = 0;
        }
    }

    /// The block's transport, before its first event. Stop, start and seek are noted here and
    /// cleared by [`Self::end_block`], after the block's events: the note-offs a host sends at a
    /// stop must not start a linger or a latch that then survives it.
    ///
    /// A seek is a song position that is not where the last block should have ended
    /// (`HostTransport::beat_at` over the block, loop wrap included) by more than
    /// `POSITION_TOLERANCE_BEATS`. `HostTransport` carries no seek flag, so a loop wrap is told
    /// by that arithmetic, and a backward jump that lands within the tolerance of an active
    /// loop's start is never a seek either (clearing at every loop would be audible; the cost is
    /// that a jump to the loop start while playing keeps lingering notes).
    pub fn begin_block(&mut self, transport: &HostTransport, frames: usize) {
        let sr = self.sample_rate;
        let playing = transport.playing;
        if playing != self.was_playing {
            self.clear_at_end = true;
        }
        let pos = transport.song_pos_beats.filter(|p| p.is_finite());
        if let (true, true, Some(pos), Some(expected)) =
            (playing, self.was_playing, pos, self.expected_pos)
        {
            let lands_on_loop_start = transport
                .loop_beats
                .is_some_and(|(start, _)| (pos - start).abs() <= POSITION_TOLERANCE_BEATS)
                && pos < expected;
            if (pos - expected).abs() > POSITION_TOLERANCE_BEATS && !lands_on_loop_start {
                self.clear_at_end = true;
            }
        }
        self.was_playing = playing;
        self.expected_pos = pos
            .filter(|_| playing)
            .map(|_| transport.beat_at(frames as f64, sr, FALLBACK_BPM))
            .filter(|b| b.is_finite());
    }

    /// The block's end, after its events: applies a stop, start or seek.
    pub fn end_block(&mut self) {
        if std::mem::take(&mut self.clear_at_end) {
            self.lingering = 0;
            self.latched = 0;
        }
    }

    /// `frames` frames were rendered.
    pub fn advance(&mut self, frames: usize) {
        self.frames += frames as u64;
    }

    /// Frames rendered since the last reset: the stream position `masks_at` counts from.
    pub fn frame(&self) -> u64 {
        self.frames
    }

    fn match_keys(&self, key: Option<u8>) -> u128 {
        match key {
            Some(k) if k < 128 => 1u128 << k,
            Some(_) => 0,
            None => u128::MAX,
        }
    }

    pub fn event(&mut self, event: &NoteEvent) {
        match *event {
            NoteEvent::On { key, channel, .. } => self.note_on(key, channel),
            NoteEvent::Off { note, .. } | NoteEvent::Choke(note) => self.note_off(note),
            NoteEvent::Expression { .. } | NoteEvent::Midi(_) => {}
        }
    }

    fn channel_range(channel: Option<i16>) -> std::ops::Range<usize> {
        match channel {
            Some(c) => {
                let c = c.clamp(0, CHANNELS as i16 - 1) as usize;
                c..c + 1
            }
            None => 0..CHANNELS,
        }
    }

    fn note_on(&mut self, key: u8, channel: i16) {
        if key >= 128 {
            return;
        }
        let ch = Self::channel_range(Some(channel)).start;
        let bit = 1u128 << key;
        self.latched = 0;
        if self.keys[ch] & bit != 0 {
            return;
        }
        self.keys[ch] |= bit;
        let class = u32::from(key);
        self.counts[(class % 12) as usize] += 1;
        self.held |= class_bit(class);
        self.held_total += 1;
        self.lingering &= !class_bit(class);
    }

    fn note_off(&mut self, note: NoteMatch) {
        let keys = self.match_keys(note.key);
        let (held_before, total_before) = (self.held, self.held_total);
        for ch in Self::channel_range(note.channel) {
            let mut gone = self.keys[ch] & keys;
            self.keys[ch] &= !gone;
            while gone != 0 {
                let key = gone.trailing_zeros();
                gone &= gone - 1;
                let class = (key % 12) as usize;
                self.counts[class] -= 1;
                if self.counts[class] == 0 {
                    self.held &= !class_bit(key);
                }
                self.held_total -= 1;
            }
        }
        if !self.midi_on || self.held_total == total_before {
            return;
        }
        let emptied = held_before & !self.held;
        if self.latch() {
            // Keys let go within `LATCH_CHORD_MS` of the last one are one chord with it; a
            // legato release further back drops out.
            for class in (0..12).filter(|&c| emptied & (1 << c) != 0) {
                self.release_frame[class] = self.frames;
                self.recent |= 1 << class;
            }
            if self.held_total == 0 {
                let window = self.chord_window() as u64;
                let together = (0..12)
                    .filter(|&c| self.frames - self.release_frame[c] <= window)
                    .fold(0, |m, c| m | (self.recent & (1 << c)));
                self.latched = held_before | together;
                self.recent = 0;
            }
        } else if self.linger_frames() > 0.0 {
            for class in 0..12 {
                if emptied & (1 << class) != 0 {
                    self.release_frame[class] = self.frames;
                    self.lingering |= 1 << class;
                }
            }
        }
    }

    /// The share of its linger time class `class` has left at frame `at` (0 when it is not
    /// lingering).
    fn share(&self, class: usize, at: f64) -> f32 {
        let len = self.linger_frames();
        if self.lingering & (1 << class) == 0 || len <= 0.0 {
            return 0.0;
        }
        (1.0 - (at - self.release_frame[class] as f64) / len).clamp(0.0, 1.0) as f32
    }

    fn lingering_at(&self, at: f64) -> u16 {
        (0..12)
            .filter(|&c| self.share(c, at) > 0.0)
            .fold(0, |m, c| m | 1 << c)
    }

    /// The frame `ahead` frames from the next frame to render (negative: behind it).
    fn frame_at(&self, ahead: i64) -> f64 {
        self.frames as f64 + ahead as f64
    }

    /// `(attract, keep)` for the frame `ahead` frames after the next one to render, or `None`
    /// when the Notes parameter's set is the target (MIDI Off). With MIDI On and nothing played,
    /// lingering or latched the masks are empty: nothing is corrected.
    pub fn masks_at(&self, ahead: i64) -> Option<(u16, u16)> {
        if !self.midi_on {
            return None;
        }
        let at = self.frame_at(ahead);
        // In Latch the classes just let go while others are still held stay targets, as a
        // linger keeps them: the chord is being released.
        let window = self.chord_window();
        let tail = (0..12)
            .filter(|&c| self.latch() && self.recent & (1 << c) != 0)
            .filter(|&c| at - self.release_frame[c] as f64 <= window)
            .fold(0, |m, c| m | 1 << c);
        let lingering = self.lingering_at(at) | tail;
        let masks = if self.held != 0 {
            (self.held, self.held | lingering)
        } else if self.latched != 0 {
            (self.latched, self.latched)
        } else {
            (lingering, lingering)
        };
        Some(masks)
    }

    /// Whether the plugin may be put to sleep: no key held, no linger still counting (the
    /// frame count only advances in processed blocks, so it must have run out first) and no chord latched
    /// during play. A latch needs no count and the stop, start or seek that ends it is seen at
    /// the wake, but a latched chord that slept through a playing song would read the song's
    /// advance as a seek and be cleared; so it sleeps only while stopped.
    pub fn is_idle(&self, playing: bool) -> bool {
        self.held == 0
            && self.lingering_at(self.frame_at(0)) == 0
            && !(playing && self.latched != 0)
    }

    pub fn readout(&self) -> MidiReadout {
        if !self.midi_on {
            return MidiReadout::default();
        }
        let at = self.frame_at(0);
        MidiReadout {
            held: self.held,
            latched: self.latched,
            lingering: std::array::from_fn(|c| self.share(c, at)),
        }
    }
}
