//! The arpeggio apart from the CLAP plumbing: the held keys, the step notes sounding, the step
//! counter, and where a step falls ([`Timeline`]): on the song's grid (swung as the song is)
//! while the transport plays, free from the key press while it is stopped. Fixed-size tables
//! only, so nothing here allocates.

use arp_patterns::{Pattern, Tone, MAX_STEP_TONES};
use clap_plugin_support::{HostTransport, NoteMatch};
use swing::Swing;
use xorshift::XorShift64Star;

/// The most keys held at once; a press past it is ignored.
pub const MAX_HELD: usize = 128;
/// A step's tones, or the few strings a guitar pattern leaves ringing, fit.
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
/// The same allowance for a gate's end and a free-run step, in beats, so neither moves a frame
/// with how the host split the blocks.
const CLOCK_EPSILON_BEATS: f64 = 1e-9;
/// The meter when the host gives none.
const FALLBACK_QUARTERS_PER_BAR: f64 = 4.0;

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
    /// The steps until its string's next turn; 1 for all but a guitar's ringing string.
    steps_left: u8,
}

pub struct Arp {
    /// Sorted by key, then channel; unique by both.
    held: [Held; MAX_HELD],
    held_len: usize,
    sounding: [Sounding; MAX_SOUNDING],
    sounding_len: usize,
    /// The step `arp_patterns::step` is asked for next.
    counter: u32,
    /// The clock of the last step's line, `None` until one played since the keys went down:
    /// free run's steps follow it a step apart.
    last_line: Option<f64>,
    rng: XorShift64Star,
}

/// Where and how long one step plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StepAt {
    /// The [`Timeline::clock`] at the step's frame.
    pub clock: f64,
    /// The clock of the line it plays for (free run's next step counts from it).
    pub line: f64,
    /// The step's length in steps of the Rate: 1 straight, longer or shorter swung.
    pub length: f64,
}

impl Arp {
    pub fn new() -> Self {
        Self {
            held: [Held::default(); MAX_HELD],
            held_len: 0,
            sounding: [Sounding::default(); MAX_SOUNDING],
            sounding_len: 0,
            counter: 0,
            last_line: None,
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

    pub fn last_line(&self) -> Option<f64> {
        self.last_line
    }

    /// A key goes down. The first after none were held starts the counter and free run over;
    /// a key already held on that channel only takes the new velocity.
    pub fn press(&mut self, key: u8, channel: i16, note_id: Option<i32>, velocity: f64) {
        if self.held_len == 0 {
            self.counter = 0;
            self.last_line = None;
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

    /// Ends the step notes whose gate is over at `clock`.
    pub fn end_due(&mut self, clock: f64, frame: u32, sink: &mut impl Sink) {
        self.end_where(frame, sink, |s| clock >= s.off_at - CLOCK_EPSILON_BEATS);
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

    /// One step at `frame`: the notes whose steps are over end first, then this step's tones
    /// start (ending a sounding note of the same key), each to end a gate's share of its last
    /// step later. A tone above key 127 is dropped; the counter advances either way.
    pub fn step(&mut self, settings: &Settings, at: StepAt, frame: u32, sink: &mut impl Sink) {
        for s in &mut self.sounding[..self.sounding_len] {
            s.steps_left = s.steps_left.saturating_sub(1);
        }
        self.end_where(frame, sink, |s| s.steps_left == 0);
        self.last_line = Some(at.line);
        let random = (self.rng.next_u64() >> 32) as u32;
        let mut tones = [Tone::default(); MAX_STEP_TONES];
        let mut keys = [0; MAX_HELD];
        for (key, h) in keys.iter_mut().zip(&self.held[..self.held_len]) {
            *key = h.key;
        }
        let count = arp_patterns::step(
            settings.pattern,
            self.counter,
            &keys[..self.held_len],
            settings.range,
            random,
            &mut tones,
        );
        self.counter = self.counter.wrapping_add(1);
        for tone in &tones[..count] {
            // A ring spans swung steps, long and short by turns: each of its steps counts as 1.
            let length = if tone.rings > 1 { 1.0 } else { at.length };
            let off_at = at.clock
                + (f64::from(tone.rings - 1) + settings.gate * length) / settings.steps_per_beat;
            let Some(h) = self.held[..self.held_len].get(tone.index).copied() else {
                continue;
            };
            let key = i16::from(h.key) + tone.semitones;
            let Some(key) = u8::try_from(key).ok().filter(|&k| k <= 127) else {
                continue;
            };
            let channel = h.channel.max(0);
            self.end_where(frame, sink, |s| s.key == key && s.channel == channel);
            if self.sounding_len == MAX_SOUNDING {
                continue;
            }
            if sink.note_on(frame, key, channel, h.velocity) {
                self.sounding[self.sounding_len] = Sounding {
                    key,
                    channel,
                    source_key: h.key,
                    source_channel: h.channel,
                    off_at,
                    steps_left: tone.rings,
                };
                self.sounding_len += 1;
            }
        }
    }
}

/// How one block places its steps.
#[derive(Clone, Copy, Debug)]
enum Mode {
    /// The transport plays with a beat timeline: on the song's grid, swung by `swing` in a
    /// meter of `quarters_per_bar` at the block's tempo `bpm`.
    Grid {
        swing: Swing,
        quarters_per_bar: f64,
        bpm: f64,
    },
    /// Stopped (or no timeline to lock to): a step every 1/rate beat from the key press.
    Free,
}

/// One block's clocks: the beat under each frame (looped) for the grid, and a clock that never
/// jumps (`clock`, beats since activation at the transport's tempo, stopped or not) for the
/// gates and free run, so a loop wrap or a seek moves the grid but never stretches or cuts a
/// gate, and a start or stop hands over without a jump.
pub struct Timeline {
    transport: HostTransport,
    unlooped: HostTransport,
    sample_rate: f64,
    clock_at_start: f64,
    mode: Mode,
}

impl Timeline {
    /// Locked to the grid only when the transport plays with a beat position; `swing` applies
    /// there alone.
    pub fn new(
        transport: HostTransport,
        sample_rate: f64,
        clock_at_start: f64,
        swing: Swing,
    ) -> Self {
        let mode = if transport.playing && transport.song_pos_beats.is_some() {
            Mode::Grid {
                swing,
                quarters_per_bar: transport
                    .quarters_per_bar
                    .unwrap_or(FALLBACK_QUARTERS_PER_BAR),
                bpm: transport.tempo_bpm.unwrap_or(FALLBACK_BPM),
            }
        } else {
            Mode::Free
        };
        Self {
            transport,
            unlooped: HostTransport {
                loop_beats: None,
                ..transport
            },
            sample_rate,
            clock_at_start,
            mode,
        }
    }

    fn unlooped_beat(&self, frame: f64) -> f64 {
        self.unlooped.beat_at(frame, self.sample_rate, FALLBACK_BPM)
    }

    /// The gate clock at `frame`.
    pub fn clock(&self, frame: u32) -> f64 {
        self.clock_at_start + self.unlooped_beat(f64::from(frame)) - self.unlooped_beat(0.0)
    }

    /// The step that starts at `frame`, if one does; `last_line` is the arpeggio's
    /// ([`Arp::last_line`]).
    pub fn step_at(
        &self,
        frame: u32,
        steps_per_beat: f64,
        last_line: Option<f64>,
    ) -> Option<StepAt> {
        match self.mode {
            Mode::Grid { swing, .. } if swing.is_straight() => {
                self.starts_step(frame, steps_per_beat).then(|| {
                    let clock = self.clock(frame);
                    StepAt {
                        clock,
                        line: clock,
                        length: 1.0,
                    }
                })
            }
            Mode::Grid {
                swing,
                quarters_per_bar,
                bpm,
            } => self.swung_step(frame, steps_per_beat, swing, quarters_per_bar, bpm),
            Mode::Free => self.free_step(frame, steps_per_beat, last_line),
        }
    }

    /// Whether a step starts at `frame`: the first frame at or past a line of the grid, a line
    /// wherever the song's beat times `steps_per_beat` is a whole number. Worked out from this
    /// frame's position and the beats one frame covers, never from the frame before, so a seek
    /// or a loop wrap re-derives the grid from the new position.
    fn starts_step(&self, frame: u32, steps_per_beat: f64) -> bool {
        let f = f64::from(frame);
        let beat = self.transport.beat_at(f, self.sample_rate, FALLBACK_BPM);
        let position = beat * steps_per_beat + GRID_EPSILON;
        let into_step = position - position.floor();
        let per_frame = (self.unlooped_beat(f) - self.unlooped_beat(f - 1.0)) * steps_per_beat;
        into_step < per_frame
    }

    /// [`Self::starts_step`] with the song's swing: a step written on line `b` starts where the
    /// song plays a note written at `b`, `swing.warp(b)`, so the line is found on the unwarped
    /// (written) beat of each frame. Its length runs to where the next line plays.
    fn swung_step(
        &self,
        frame: u32,
        steps_per_beat: f64,
        swing: Swing,
        quarters_per_bar: f64,
        bpm: f64,
    ) -> Option<StepAt> {
        let tempo = |_: f64| bpm;
        let f = f64::from(frame);
        let played = self.transport.beat_at(f, self.sample_rate, FALLBACK_BPM);
        let per_frame = self.unlooped_beat(f) - self.unlooped_beat(f - 1.0);
        let written = swing.unwarp(played, quarters_per_bar, tempo);
        let before = swing.unwarp(played - per_frame, quarters_per_bar, tempo);
        let position = written * steps_per_beat + GRID_EPSILON;
        let into_step = position - position.floor();
        if into_step >= (written - before) * steps_per_beat {
            return None;
        }
        let line = position.floor() / steps_per_beat;
        let next = (position.floor() + 1.0) / steps_per_beat;
        let length = (swing.warp(next, quarters_per_bar, tempo)
            - swing.warp(line, quarters_per_bar, tempo))
            * steps_per_beat;
        let clock = self.clock(frame);
        Some(StepAt {
            clock,
            line: clock,
            length,
        })
    }

    /// Free run: the first step at the press (no line yet), then one on the first frame at or
    /// past each 1/rate beat of the clock after the last. A step more than a whole step late
    /// (the Rate just shortened) plays now and counts from here, rather than catching up.
    fn free_step(&self, frame: u32, steps_per_beat: f64, last_line: Option<f64>) -> Option<StepAt> {
        let clock = self.clock(frame);
        let step_beats = 1.0 / steps_per_beat;
        let line = match last_line {
            None => clock,
            Some(last) => {
                let due = last + step_beats;
                if clock < due - CLOCK_EPSILON_BEATS {
                    return None;
                }
                if clock - due >= step_beats {
                    clock
                } else {
                    due
                }
            }
        };
        Some(StepAt {
            clock,
            line,
            length: 1.0,
        })
    }
}
