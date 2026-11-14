//! The arpeggio apart from the CLAP plumbing: the held keys, the step notes sounding, the step
//! counter, and where on the song's grid a step falls ([`Timeline`]). Fixed-size tables only,
//! so nothing here allocates.

use arp_patterns::{Pattern, Tone, MAX_STEP_TONES};
use clap_plugin_support::{HostTransport, NoteMatch};
use xorshift::XorShift64Star;

/// The most keys held at once; a press past it is ignored.
pub const MAX_HELD: usize = 128;
/// One step sounds at a time (a step ends the last one's notes), so its tones bound this.
const MAX_SOUNDING: usize = MAX_STEP_TONES;
/// The Random pattern's seed at activation and after every `reset`, so two runs from the same
/// start play the same notes.
pub const RANDOM_SEED: u64 = 0x4152_5045_4747_4941;
/// The tempo when the host gives a beat position but no tempo.
pub const FALLBACK_BPM: f64 = 120.0;
/// How far under a grid line (in steps) a frame may sit and still count as on it: the
/// transport's fixed-point position and the per-block sums round by far less, while one frame
/// is far more (a step of 1/12 at 300 BPM is still 800 frames at 48 kHz).
pub(crate) const GRID_EPSILON: f64 = 1e-6;
/// The same allowance for a gate's end, in beats, so the end does not move a frame with how the
/// host split the blocks.
const GATE_EPSILON_BEATS: f64 = 1e-9;

/// The parameters as one block segment uses them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub pattern: Pattern,
    pub steps_per_beat: f64,
    pub range: u8,
    /// The share of a step a note sounds, 0.05..=1.
    pub gate: f64,
}

/// Where a step's notes go: the plugin's output list, at a frame of the block.
pub trait Sink {
    /// Returns whether the host took it; a note it refused is not counted as sounding.
    fn note_on(&mut self, frame: u32, key: u8, channel: i16, velocity: f64) -> bool;
    fn note_off(&mut self, frame: u32, key: u8, channel: i16);
}

#[derive(Clone, Copy, Debug, Default)]
struct Held {
    key: u8,
    channel: i16,
    note_id: Option<i32>,
    velocity: f64,
}

impl Held {
    fn matches(&self, m: &NoteMatch) -> bool {
        m.key.is_none_or(|k| k == self.key)
            && m.channel.is_none_or(|c| c == self.channel)
            && match (m.note_id, self.note_id) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }
}

/// A step note on: the key sent, and the held key it came from (its release ends it).
#[derive(Clone, Copy, Debug, Default)]
struct Sounding {
    key: u8,
    channel: i16,
    source_key: u8,
    source_channel: i16,
    /// The [`Timeline::clock`] value its gate ends at.
    off_at: f64,
}

pub struct Arp {
    /// Sorted by key, then channel; unique by both.
    held: [Held; MAX_HELD],
    held_len: usize,
    sounding: [Sounding; MAX_SOUNDING],
    sounding_len: usize,
    /// The step `arp_patterns::step` is asked for next.
    counter: u32,
    rng: XorShift64Star,
}

impl Arp {
    pub fn new() -> Self {
        Self {
            held: [Held::default(); MAX_HELD],
            held_len: 0,
            sounding: [Sounding::default(); MAX_SOUNDING],
            sounding_len: 0,
            counter: 0,
            rng: XorShift64Star::new(RANDOM_SEED),
        }
    }

    /// The start-up state: nothing held, nothing sounding (the host ends what it passed on),
    /// the counter at 0 and Random reseeded.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn has_held(&self) -> bool {
        self.held_len > 0
    }

    pub fn has_sounding(&self) -> bool {
        self.sounding_len > 0
    }

    /// A key goes down. The first after none were held starts the counter over; a key already
    /// held on that channel only takes the new velocity.
    pub fn press(&mut self, key: u8, channel: i16, note_id: Option<i32>, velocity: f64) {
        if self.held_len == 0 {
            self.counter = 0;
        }
        let new = Held {
            key,
            channel,
            note_id,
            velocity,
        };
        let held = &self.held[..self.held_len];
        match held.binary_search_by(|h| (h.key, h.channel).cmp(&(key, channel))) {
            Ok(i) => self.held[i] = new,
            Err(i) if self.held_len < MAX_HELD => {
                self.held.copy_within(i..self.held_len, i + 1);
                self.held[i] = new;
                self.held_len += 1;
            }
            Err(_) => {}
        }
    }

    /// Keys released (or choked) at `frame`: no step draws from them from now on, and the step
    /// notes they are sounding end here.
    pub fn release(&mut self, m: &NoteMatch, frame: u32, sink: &mut impl Sink) {
        let mut i = 0;
        while i < self.held_len {
            let h = self.held[i];
            if h.matches(m) {
                self.end_where(frame, sink, |s| {
                    s.source_key == h.key && s.source_channel == h.channel
                });
                self.held.copy_within(i + 1..self.held_len, i);
                self.held_len -= 1;
            } else {
                i += 1;
            }
        }
    }

    /// Ends every sounding step note at `frame`.
    pub fn end_all(&mut self, frame: u32, sink: &mut impl Sink) {
        self.end_where(frame, sink, |_| true);
    }

    /// Ends the step notes whose gate is over at `clock`.
    pub fn end_due(&mut self, clock: f64, frame: u32, sink: &mut impl Sink) {
        self.end_where(frame, sink, |s| clock >= s.off_at - GATE_EPSILON_BEATS);
    }

    fn end_where(&mut self, frame: u32, sink: &mut impl Sink, ends: impl Fn(&Sounding) -> bool) {
        let mut i = 0;
        while i < self.sounding_len {
            let s = self.sounding[i];
            if ends(&s) {
                sink.note_off(frame, s.key, s.channel);
                self.sounding.copy_within(i + 1..self.sounding_len, i);
                self.sounding_len -= 1;
            } else {
                i += 1;
            }
        }
    }

    /// One step at `frame` (clock `clock`): the last step's notes end first, then this step's
    /// tones start, each to end a gate's share of a step later. A tone above key 127 is
    /// dropped; the counter advances either way.
    pub fn step(&mut self, settings: &Settings, clock: f64, frame: u32, sink: &mut impl Sink) {
        self.end_all(frame, sink);
        let random = (self.rng.next_u64() >> 32) as u32;
        let mut tones = [Tone::default(); MAX_STEP_TONES];
        let count = arp_patterns::step(
            settings.pattern,
            self.counter,
            self.held_len,
            settings.range,
            random,
            &mut tones,
        );
        self.counter = self.counter.wrapping_add(1);
        let off_at = clock + settings.gate / settings.steps_per_beat;
        for tone in &tones[..count] {
            let Some(h) = self.held[..self.held_len].get(tone.index).copied() else {
                continue;
            };
            let key = u32::from(h.key) + 12 * u32::from(tone.octave);
            if key > 127 || self.sounding_len == MAX_SOUNDING {
                continue;
            }
            let key = key as u8;
            let channel = h.channel.max(0);
            if sink.note_on(frame, key, channel, h.velocity) {
                self.sounding[self.sounding_len] = Sounding {
                    key,
                    channel,
                    source_key: h.key,
                    source_channel: h.channel,
                    off_at,
                };
                self.sounding_len += 1;
            }
        }
    }
}

/// One block's song clock: the beat under each frame (looped) for the grid, and a clock that
/// never jumps (`clock`, beats since activation while playing) for the gates, so a loop wrap
/// or a seek moves the grid but never stretches or cuts a gate.
pub struct Timeline {
    transport: HostTransport,
    unlooped: HostTransport,
    sample_rate: f64,
    clock_at_start: f64,
}

impl Timeline {
    pub fn new(transport: HostTransport, sample_rate: f64, clock_at_start: f64) -> Self {
        Self {
            transport,
            unlooped: HostTransport {
                loop_beats: None,
                ..transport
            },
            sample_rate,
            clock_at_start,
        }
    }

    fn unlooped_beat(&self, frame: f64) -> f64 {
        self.unlooped.beat_at(frame, self.sample_rate, FALLBACK_BPM)
    }

    /// The gate clock at `frame`.
    pub fn clock(&self, frame: u32) -> f64 {
        self.clock_at_start + self.unlooped_beat(f64::from(frame)) - self.unlooped_beat(0.0)
    }

    /// Whether a step starts at `frame`: the first frame at or past a line of the grid, a line
    /// wherever the song's beat times `steps_per_beat` is a whole number. Worked out from this
    /// frame's position and the beats one frame covers, never from the frame before, so a seek
    /// or a loop wrap re-derives the grid from the new position.
    pub fn starts_step(&self, frame: u32, steps_per_beat: f64) -> bool {
        let f = f64::from(frame);
        let beat = self.transport.beat_at(f, self.sample_rate, FALLBACK_BPM);
        let position = beat * steps_per_beat + GRID_EPSILON;
        let into_step = position - position.floor();
        let per_frame = (self.unlooped_beat(f) - self.unlooped_beat(f - 1.0)) * steps_per_beat;
        into_step < per_frame
    }
}
