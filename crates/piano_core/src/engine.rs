//! The piano engine: notes in, stereo out. A note is one voice, or two where its velocity falls
//! between two velocity layers (the morph, `morph.rs`); the nearest root is re-pitched, the
//! level comes from the Touch law. Every array is sized in `new`; `note_on`, `note_off` and
//! `render` allocate nothing and take no lock.
//!
//! Calling rules, for every event method that takes a frame (`note_on`, `note_off`,
//! `hold_silently`, `set_pedal`, `set_sostenuto`, `express`; `set_soft` takes none, only a note-on reads
//! it): `frame` is an offset into the next `render` block, and events must come in order of
//! frame, across all kinds; a later call with an earlier frame is applied at the later one. A
//! key above 127 does nothing. `set_width` snaps to its value while nothing has been rendered
//! yet (a project's first block), and glides from then on.

use crate::ageing::{self, Rate};
use crate::damper::{self, PedalLane};
use crate::ep_fx::EpFx;
use crate::frame_queue::{FrameQueue, Overflow};
use crate::grid;
use crate::keymap::{self, KeyPlan};
use crate::manifest::{Decay, SetKind};
use crate::morph::{self, Part, MAX_BLEND_PAIRS};
use crate::noise::NoiseBank;
use crate::resonance::{self, Resonance};
use crate::set::SoundSet;
use crate::tally::Tally;
use crate::touch;
use crate::unison;
use crate::variation::{Strike, Variation};
use crate::voice::{Pair, Role, Start, Voice};
use crate::width::{self, Smoother};
use biquad::BiquadCoeffs;
use decibel::db_to_gain_f64;
use note_expression::{Kind, NoteExpressions};
use std::sync::Arc;

/// The most notes the engine can hold at once.
pub const MAX_POLYPHONY: usize = 128;

/// The limits fixed when the engine is built. A deterministic cap, never a measured one, so an
/// export renders what the live session played.
#[derive(Clone, Copy, Debug)]
pub struct Caps {
    /// Notes sounding at once; the next one steals.
    pub polyphony: usize,
    /// Whether a grand note gets its unison voice when Width asks for one. Off, with
    /// `variation` off and Width 1, is the set as recorded (tests and A/B renders).
    pub unison: bool,
    /// Whether each strike draws its small pitch, level and onset difference (`variation.rs`).
    pub variation: bool,
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            polyphony: 64,
            unison: true,
            variation: true,
        }
    }
}

pub struct Engine {
    set: Arc<SoundSet>,
    keys: [KeyPlan; 128],
    /// Twice the polyphony and room for every blend pair's second voice: a stolen voice keeps
    /// its slot for its fade while the new note takes another.
    voices: Box<[Voice]>,
    /// The voices that count against the polyphony, the pair cap and the unison cap.
    tally: Tally,
    polyphony: usize,
    fade_frames: usize,
    /// The fade of an older note a re-strike of its key takes over.
    restrike_fade_frames: usize,
    /// Per key, the damper's fall in nepers per frame.
    dampers: [f64; 128],
    /// The pedal as applied (0..1), the events not yet reached, and the frames rendered.
    pedal: f32,
    /// The pedal as the last `set_pedal` left it, which is where it stands at any note event
    /// that follows (events come in frame order).
    pedal_ahead: f32,
    /// The soft pedal as the last `set_soft` left it: it is read only when a note starts.
    soft: f32,
    lane: PedalLane,
    /// Note expressions waiting for their frame, each already addressed to a note's age.
    expressions: FrameQueue<PendingExpression, EXPRESSION_CAPACITY>,
    /// What a voice's expressions are at its note-on, made for the host's rate.
    neutral_expressions: NoteExpressions,
    clock: u64,
    touch: f64,
    /// -1..=1: moves the morph position along the layers (brighter above 0).
    tone: f64,
    /// How long the two voices of a blend sound before the farther fades out: 0 never pairs,
    /// infinity keeps the pair for the whole note.
    blend_secs: f64,
    sample_rate: f64,
    blend_fade_frames: usize,
    centres: Box<[u8]>,
    /// The tilt's corner filter at the host's rate.
    high_pass: BiquadCoeffs,
    next_age: u64,
    /// Per key, how the ageing low-pass falls (`ageing::rate`, worked out once).
    pub(crate) rates: [Rate; 128],
    /// The whole instrument's pitch offset in cents and as a ratio, for notes that start now.
    tune_cents: f64,
    tune_ratio: f64,
    /// Whether a unison voice is held to its note's decay (`ageing::Cap`); a test turns it off
    /// to render the unison as it sounded before.
    pub(crate) unison_cap: bool,
    pub(crate) resonance: Resonance,
    /// Per key, the unison voice's root and ratio; none for a mono set.
    unisons: [Option<KeyPlan>; 128],
    unison_on: bool,
    unison_gain: f32,
    unison_fade_frames: usize,
    variation: Variation,
    width: Smoother,
    /// A stereo set takes Width as the M/S side gain; a mono set pans its voices instead.
    stereo: bool,
    /// The mechanical noises' pool; `None` for a set without noises.
    noise: Option<NoiseBank>,
    /// The electric piano's Drive, Chorus and Tremolo, run on the output; `None` unless the set
    /// says it is an electric one.
    fx: Option<EpFx>,
}

/// Expression events the engine holds for a block (the plugin's note event capacity); one past
/// it is dropped.
const EXPRESSION_CAPACITY: usize = 1024;

/// One expression for the voices of the note struck at `age` on `key`.
#[derive(Clone, Copy)]
struct PendingExpression {
    key: u8,
    age: u64,
    kind: Kind,
    value: f64,
}

impl Default for PendingExpression {
    fn default() -> Self {
        Self {
            key: 0,
            age: 0,
            kind: Kind::Pan,
            value: 0.0,
        }
    }
}

/// What the voices of one struck note share.
struct Note {
    key: u8,
    age: u64,
    decay: Option<Decay>,
    /// The main voice's pace through its file (frames per output frame), for the unison's cap.
    step: f64,
    /// The note's gain from its velocity and Touch.
    level: f32,
    soft_gain: f32,
    frame: usize,
    strike: Strike,
}

/// An older note on a key the player strikes again fades out over this long.
pub const RESTRIKE_FADE_SECS: f64 = 0.03;
/// Notes a key holds at once with the pedal down; the next strike fades the oldest.
const NOTES_PER_KEY: usize = 2;
/// The pedal counts as down from here, for the notes-per-key rule.
const PEDAL_DOWN: f32 = 0.5;

/// Width's default: the recording's own stereo image (side x 1).
pub const DEFAULT_WIDTH: f64 = 1.0;

/// The default `blend_secs`: the blend lasts through the strike, where the ear judges a
/// velocity layer, and ends before two unrelated takes' partial phases comb the sound.
pub const DEFAULT_BLEND_SECS: f64 = 0.3;

/// The highest MIDI key; a key above it is no key.
const MAX_KEY: u8 = 127;
/// Tune's range in cents either way.
pub const MAX_TUNE_CENTS: f64 = 50.0;

impl Engine {
    pub fn new(set: Arc<SoundSet>, caps: Caps, sample_rate: f64) -> Self {
        let kind = set.kind;
        let polyphony = caps.polyphony.clamp(1, MAX_POLYPHONY);
        let pairs = MAX_BLEND_PAIRS.min(polyphony);
        let keys = keymap::plan(&set, sample_rate);
        let unisons = unison::plan(&set, &keys, sample_rate);
        // A fading unison voice keeps its slot while the next one takes another.
        let unison_slots = if unisons.iter().any(Option::is_some) {
            2 * unison::MAX_VOICES
        } else {
            0
        };
        Self {
            keys,
            unisons,
            unison_on: caps.unison && !kind.plucked(),
            unison_gain: db_to_gain_f64(unison::LEVEL_DB) as f32,
            unison_fade_frames: (unison::FADE_SECS * sample_rate).round() as usize,
            variation: Variation::new(caps.variation),
            width: Smoother::new(DEFAULT_WIDTH, sample_rate),
            stereo: set.channels == 2,
            centres: set.layers.iter().map(|l| l.velocity_centre).collect(),
            resonance: Resonance::new(&set, sample_rate),
            noise: NoiseBank::new(&set, sample_rate),
            fx: (set.kind == SetKind::Electric).then(|| EpFx::new(sample_rate)),
            set,
            voices: vec![Voice::idle(); polyphony * 2 + pairs + unison_slots].into_boxed_slice(),
            tally: Tally::default(),
            polyphony,
            fade_frames: (resampling::STEAL_FADE_SECS as f64 * sample_rate).round() as usize,
            restrike_fade_frames: (RESTRIKE_FADE_SECS * sample_rate).round() as usize,
            dampers: std::array::from_fn(|k| damper::damper_rate(kind, k as u8, sample_rate)),
            pedal: 0.0,
            pedal_ahead: 0.0,
            soft: 0.0,
            lane: PedalLane::new(),
            expressions: FrameQueue::new(Overflow::Drop),
            neutral_expressions: NoteExpressions::new(sample_rate as f32),
            clock: 0,
            touch: touch::TOUCH_DEFAULT,
            tone: 0.0,
            blend_secs: DEFAULT_BLEND_SECS,
            sample_rate,
            blend_fade_frames: (morph::BLEND_FADE_SECS * sample_rate).round() as usize,
            high_pass: BiquadCoeffs::first_order(true, morph::TILT_CORNER_HZ, sample_rate as f32),
            next_age: 0,
            rates: std::array::from_fn(|k| ageing::rate(k as u8)),
            tune_cents: 0.0,
            tune_ratio: 1.0,
            unison_cap: true,
        }
    }

    /// Frames of the file a note of `plan` advances per output frame.
    fn step(&self, plan: &KeyPlan) -> f64 {
        plan.ratio * self.tune_ratio
    }

    /// Touch (0..1) for the notes that start from now on: a grand's dynamic range, a plucked
    /// set's response to velocity (0 none).
    pub fn set_touch(&mut self, touch: f64) {
        self.touch = touch.clamp(0.0, 1.0);
    }

    /// Tone (-1..=1) for the notes that start from now on: positive plays the brighter layers
    /// and tilt for a velocity, by a quarter of the layer range at 1; a set of one layer tilts
    /// its note by up to 6 dB either way instead.
    pub fn set_tone(&mut self, tone: f64) {
        self.tone = tone.clamp(-1.0, 1.0);
    }

    /// How long, from now on, a note between two layers sounds both before the farther fades
    /// out over 150 ms: 0 plays the nearer layer alone (with the tilt), infinity keeps both
    /// for the whole note.
    pub fn set_blend_secs(&mut self, secs: f64) {
        self.blend_secs = secs.max(0.0);
    }

    /// Width (0..=1.3), moved without a zipper. A stereo set (the grand): the M/S side gain, 0
    /// mono, 1 the recording as it is, and the unison's amount (0 at 0.5 and below, full at
    /// 1.3) for the notes that start from now on. A mono set (the electric): its voices
    /// panned by key position, the spread scaled by Width, 0 centred. The bank's spread
    /// follows up to 1.
    pub fn set_width(&mut self, width: f64) {
        self.width.set_target(width);
        // Nothing has sounded yet: there is no zipper to avoid.
        if self.clock == 0 {
            self.width.snap();
            self.resonance.set_width(self.width.current().min(1.0));
        }
    }

    /// Tune (-50..=50 cents): the whole instrument's pitch, for the notes that start from now
    /// on (a sounding note keeps its pitch: its voices are already reading their file) and for
    /// the resonance bank's strings at once, which keep their ring and go on at the new pitch
    /// without a click.
    pub fn set_tune_cents(&mut self, cents: f64) {
        if cents.is_nan() {
            return;
        }
        let cents = cents.clamp(-MAX_TUNE_CENTS, MAX_TUNE_CENTS);
        if cents == self.tune_cents {
            return;
        }
        self.tune_cents = cents;
        self.tune_ratio = (cents / 1200.0).exp2();
        self.resonance.set_tune_cents(&self.set, cents);
    }

    /// Resonance (0..1): how loud the strings ring with the notes and how long. 0 (the
    /// default) leaves the bank out, the output bit for bit as without it.
    pub fn set_resonance(&mut self, resonance: f64) {
        self.resonance.set_level(resonance as f32);
    }

    /// Drive (0..1), the electric piano's saturation (a soft clip, unity for a quiet note); 0 is a bit-exact
    /// bypass. A grand has none: this does nothing.
    pub fn set_drive(&mut self, drive: f64) {
        if let Some(fx) = &mut self.fx {
            fx.set_drive(drive);
        }
    }

    /// Chorus (0..1), the electric piano's chorus: the knob's top is the classic chorus (dry
    /// and wet in equal parts), never the vibrato; 0 is a bit-exact bypass. Does nothing on a
    /// grand.
    pub fn set_chorus(&mut self, chorus: f64) {
        if let Some(fx) = &mut self.fx {
            fx.set_chorus(chorus);
        }
    }

    /// Tremolo (0..1), the electric piano's autopan depth; 0 is a bit-exact bypass. Does
    /// nothing on a grand.
    pub fn set_tremolo(&mut self, depth: f64) {
        if let Some(fx) = &mut self.fx {
            fx.set_tremolo(depth);
        }
    }

    /// The tremolo's rate in Hz (0.1..=20); its phase carries on, so a change never clicks.
    pub fn set_tremolo_rate(&mut self, hz: f64) {
        if let Some(fx) = &mut self.fx {
            fx.set_tremolo_rate(hz);
        }
    }

    /// Catches the effects' LFOs up on `frames` the host let the plugin sleep, as if it had
    /// rendered that much silence. The voices and the bank have nothing to catch up.
    pub fn advance(&mut self, frames: u64) {
        if let Some(fx) = &mut self.fx {
            fx.advance(frames);
        }
    }

    /// The sostenuto pedal (CC66, 0..1) at `frame` of the next block: from 0.5 up it catches the
    /// keys held at that instant, whose strings stay free until it comes back up.
    pub fn set_sostenuto(&mut self, value: f64, frame: usize) {
        self.resonance
            .push_sostenuto(self.clock + frame as u64, value.clamp(0.0, 1.0) as f32);
    }

    /// The soft pedal (CC67, 0..1): notes that start after it are softer (-3 dB), darker
    /// (-3 dB tilt) and play a velocity 0.1 lower, all times the value. Only a note-on reads it,
    /// and events come in frame order, so it takes no frame. A plucked set ignores it.
    pub fn set_soft(&mut self, value: f64) {
        if self.set.kind.plucked() {
            return;
        }
        self.soft = value.clamp(0.0, 1.0) as f32;
    }

    /// Presses `key` at `frame` without a sound (it frees its string for the resonance until
    /// `note_off`), as a key held down silently.
    pub fn hold_silently(&mut self, key: u8, frame: usize) {
        if key > MAX_KEY {
            return;
        }
        self.resonance
            .push_key(self.clock + frame as u64, key, true);
        if let Some(noise) = &mut self.noise {
            noise.key_down(key);
        }
    }

    /// Mechanics (0..1): the level of the release and pedal noises together. 0 (the default)
    /// starts none; a set without noises has none to start.
    pub fn set_mechanics(&mut self, mechanics: f64) {
        if let Some(noise) = &mut self.noise {
            noise.set_mechanics(mechanics);
        }
    }

    /// Whether a pedal move starts a pedal noise (on by default). The pedal itself works either
    /// way; two engines fed one pedal switch it on for one only, or the noise sounds twice.
    pub fn set_pedal_noises(&mut self, on: bool) {
        if let Some(noise) = &mut self.noise {
            noise.set_pedal_noises(on);
        }
    }

    /// Whether nothing sounds and nothing will without a new event: no voice of any kind
    /// (a fading one included), no noise (a waiting one included) and the resonance bank
    /// asleep. The plugin's sleep decision.
    pub fn is_silent(&self) -> bool {
        self.voices.iter().all(|v| !v.active)
            && self.noise.as_ref().is_none_or(NoiseBank::is_idle)
            && self.resonance.is_asleep()
    }

    /// The running counts, for the tests: notes against the polyphony (a blend's second voice
    /// is part of its note), blend pairs with both voices sounding, unison voices against the
    /// cap of 16.
    #[cfg(test)]
    pub(crate) fn active_voices(&self) -> usize {
        self.tally.notes
    }

    #[cfg(test)]
    pub(crate) fn blend_pairs(&self) -> usize {
        self.tally.pairs
    }

    #[cfg(test)]
    pub(crate) fn unison_voices(&self) -> usize {
        self.tally.unisons
    }

    /// Whether the running counts agree with the voices.
    #[cfg(test)]
    pub(crate) fn tally_is_right(&self) -> bool {
        self.tally == Tally::recount(&self.voices)
    }

    /// Whether `key` has a note that has not been stolen (a released one still fading counts).
    pub fn is_sounding(&self, key: u8) -> bool {
        self.voices.iter().any(|v| v.counts_on(key))
    }

    /// The voices, for the tests' counting (`test_support`).
    #[cfg(test)]
    pub(crate) fn voices(&self) -> &[Voice] {
        &self.voices
    }

    /// The noise pool, for the tests' counting.
    #[cfg(test)]
    pub(crate) fn noise_bank(&self) -> Option<&NoiseBank> {
        self.noise.as_ref()
    }

    /// Starts a note at `frame` of the next `render` block (a frame past the block waits).
    /// `velocity` is on MIDI's scale, 1..=127, fractions allowed; a velocity of 0 or below is a
    /// note-off, as in MIDI (with the release velocity "not sensed").
    pub fn note_on(&mut self, key: u8, velocity: f64, frame: usize) {
        if key > MAX_KEY {
            return;
        }
        if velocity.is_nan() || velocity <= 0.0 {
            self.note_off(key, 0.0, frame);
            return;
        }
        self.resonance
            .push_key(self.clock + frame as u64, key, true);
        if let Some(noise) = &mut self.noise {
            noise.key_down(key);
        }
        debug_assert_eq!(self.tally, Tally::recount(&self.voices));
        let kind = self.set.kind;
        let soft = f64::from(self.soft);
        let level = if kind.plucked() {
            touch::plucked_level(velocity, self.touch)
        } else {
            touch::level(velocity, self.touch)
        };
        self.make_room_on_key(key, frame);
        if self.tally.notes >= self.polyphony {
            self.steal(frame);
        }
        let plan = self.keys[usize::from(key)];
        let x = morph::position(
            &self.centres,
            (velocity - resonance::SOFT_VELOCITY * soft).max(1.0),
            self.tone,
        );
        let mut morph = morph::plan(x, &self.set.roots[plan.root].gaps);
        // One layer has no brighter or softer take to move to: Tone tilts the note instead, and
        // a plucked set's velocity by half its level change.
        if self.centres.len() == 1 {
            let pluck = if kind.plucked() {
                touch::plucked_db(velocity, self.touch) / 2.0
            } else {
                0.0
            };
            morph.near.tilt_db =
                (self.tone * morph::TILT_DB + pluck).clamp(-morph::TILT_DB, morph::TILT_DB);
        }
        morph.near.tilt_db += resonance::SOFT_TILT_DB * soft;
        if let Some(far) = &mut morph.far {
            far.tilt_db += resonance::SOFT_TILT_DB * soft;
        }
        let soft_gain = db_to_gain_f64(resonance::SOFT_LEVEL_DB * soft) as f32;
        let samples = &self.set.roots[plan.root].samples;
        // Two layers that are one file blend into themselves (+3 dB, no timbre change): one
        // voice and no tilt, as there is nothing to bridge.
        let shared = morph.far.is_some_and(|far| {
            Arc::ptr_eq(&samples[morph.near.layer].audio, &samples[far.layer].audio)
        });
        let far = morph
            .far
            .filter(|_| !shared && self.blend_secs > 0.0 && self.tally.pairs < MAX_BLEND_PAIRS);
        let near = match far {
            Some(_) => morph.near,
            None if shared => Part {
                tilt_db: 0.0,
                ..morph.alone()
            },
            None => morph.alone(),
        };
        let wait = if self.blend_secs.is_finite() {
            (self.blend_secs * self.sample_rate).round() as u64
        } else {
            u64::MAX
        };
        let fade_frames = self.blend_fade_frames;
        let coherence = far.map_or(0.0, |f| {
            self.set.roots[plan.root].coherence[f.layer.min(morph.near.layer)]
        });
        let pair = || {
            far.map(|f| Pair {
                angle: f.weight.asin() as f32,
                coherence,
                wait,
                fade_frames,
            })
        };
        // One note, one decay: a pair's voices both follow the nearer layer's numbers.
        let decay = samples[morph.near.layer].decay;
        let age = self.next_age;
        self.next_age += 1;
        let strike = self
            .variation
            .next(key, self.set.sample_rate, self.set.pre_roll_frames);
        let note = Note {
            key,
            age,
            decay,
            step: self.step(&plan),
            level,
            soft_gain,
            frame,
            strike,
        };
        // The voice array holds the polyphony's notes, every pair's second voice and every
        // unison voice with room for the fading ones, so a slot is always there.
        let Some(slot) = self.free_slot() else {
            debug_assert!(
                false,
                "the voice array is sized for every voice a note can need"
            );
            return;
        };
        self.start_voice(slot, &note, plan, near, pair(), Role::Main);
        if let Some(far) = far {
            if let Some(slot) = self.free_slot() {
                self.start_voice(slot, &note, plan, far, pair(), Role::Far);
            }
        }
        if let Some(own) = self.unisons[usize::from(key)].filter(|_| self.wants_unison()) {
            self.start_unison(&note, own, morph.alone(), shared);
        }
    }

    /// Whether a note that starts now gets a unison voice: the switch is on and Width asks for
    /// some.
    fn wants_unison(&self) -> bool {
        self.unison_on && width::unison_amount(self.width.target()) > 0.0
    }

    /// The note's unison voice, its nearest layer alone, after fading the oldest unison voice
    /// when 16 already sound.
    fn start_unison(&mut self, note: &Note, plan: KeyPlan, part: Part, shared: bool) {
        let oldest = (self.tally.unisons >= unison::MAX_VOICES)
            .then(|| {
                self.voices
                    .iter()
                    .filter(|v| v.counted_role() == Some(Role::Unison))
                    .map(|v| v.age)
                    .min()
            })
            .flatten();
        if let Some(age) = oldest {
            let fade = self.unison_fade_frames;
            self.fade_voices(note.frame, fade, |v| v.role == Role::Unison && v.age == age);
        }
        let part = if shared {
            Part {
                tilt_db: 0.0,
                ..part
            }
        } else {
            part
        };
        if let Some(slot) = self.free_slot() {
            self.start_voice(slot, note, plan, part, None, Role::Unison);
        }
    }

    /// At most two notes per key: with the pedal up a re-strike fades every older note of the
    /// key, with it down both ring and a third fades the oldest.
    fn make_room_on_key(&mut self, key: u8, frame: usize) {
        let down = self.pedal_ahead >= PEDAL_DOWN;
        let mut ages = [0u64; 2 * NOTES_PER_KEY];
        let mut count = 0;
        for v in self.voices.iter().filter(|v| v.counts_on(key)) {
            if !ages[..count].contains(&v.age) && count < ages.len() {
                ages[count] = v.age;
                count += 1;
            }
        }
        let ages = &mut ages[..count];
        ages.sort_unstable();
        // The oldest go until the room is left for the new note.
        let keep = if down { NOTES_PER_KEY - 1 } else { 0 };
        let fade = self.restrike_fade_frames;
        for &age in &ages[..count.saturating_sub(keep)] {
            self.fade_voices(frame, fade, |v| v.age == age);
        }
    }

    /// Marks the active voices `pick` chooses stolen (they stop counting) and fades them out
    /// over `frames` from `frame`. A note's voices share its age, so `|v| v.age == age` takes the
    /// whole note, a blend pair together.
    fn fade_voices(&mut self, frame: usize, frames: usize, pick: impl Fn(&Voice) -> bool) {
        for v in self.voices.iter_mut().filter(|v| v.active && pick(v)) {
            self.tally.remove(v);
            v.stolen = true;
            v.fade_out(frame, frames);
        }
    }

    /// Starts one voice of `note` reading `plan`'s root at `part`'s layer, in `role`.
    fn start_voice(
        &mut self,
        slot: usize,
        note: &Note,
        plan: KeyPlan,
        part: Part,
        pair: Option<Pair>,
        role: Role,
    ) {
        let key = note.key;
        let unison = role == Role::Unison;
        let (step, capped) = (self.step(&plan), unison && self.unison_cap);
        let sample = &self.set.roots[plan.root].samples[part.layer];
        // The slot may hold a stolen voice cut short: it is not counted, a live one would be.
        self.tally.remove(&self.voices[slot]);
        let voice = &mut self.voices[slot];
        voice.key = key;
        voice.root = plan.root;
        voice.layer = part.layer;
        voice.gain = note.level
            * note.soft_gain
            * sample.gain
            * sample.level_keep(part.tilt_db)
            * note.strike.gain
            * if unison { self.unison_gain } else { 1.0 };
        voice.age = note.age;
        voice.start(Start {
            pos: f64::from(self.set.pre_roll_frames) - note.strike.back,
            step: step * note.strike.ratio,
            start_in: note.frame,
            ageing: (sample.loop_points.is_some() || note.decay.is_some()).then_some(
                ageing::Plan {
                    decay: note.decay,
                    loop_start: sample.loop_points.map(|l| l.start as f64),
                    rate: self.rates[usize::from(key)],
                    step,
                    file_rate: f64::from(self.set.sample_rate),
                    host_rate: self.sample_rate,
                    cap: note
                        .decay
                        .zip(sample.decay)
                        .filter(|(main, own)| capped && !main.from_strike && !own.from_strike)
                        .map(|(main, own)| ageing::Cap {
                            main,
                            main_step: note.step,
                            own,
                        }),
                },
            ),
            role,
            pan_x: if self.stereo || unison {
                0.0
            } else {
                width::key_position(key)
            },
            damper: self.dampers[usize::from(key)],
            damper_strength: damper::damper_strength(self.set.kind, key),
            pedal: self.pedal,
            tilt: (db_to_gain_f64(part.tilt_db) - 1.0) as f32,
            high_pass: self.high_pass,
            pair,
            expressions: self.neutral_expressions,
        });
        self.tally.add(&self.voices[slot]);
    }

    /// Releases the notes of `key` at `frame` of the next block: the damper falls on them (at
    /// the pedal's pace; with it down they ring on), and with it up the key's release noise
    /// sounds at `release_velocity` (MIDI scale; 0, a keyboard's "not sensed", counts as 64).
    pub fn note_off(&mut self, key: u8, release_velocity: f64, frame: usize) {
        if key > MAX_KEY {
            return;
        }
        self.resonance
            .push_key(self.clock + frame as u64, key, false);
        if let Some(noise) = &mut self.noise {
            noise.key_up(
                key,
                release_velocity,
                self.clock + frame as u64,
                self.pedal_ahead,
                self.width.target(),
            );
        }
        for v in self.voices.iter_mut() {
            if v.counts_on(key) {
                v.note_off(frame);
            }
        }
    }

    /// One expression (`note_expression::NoteExpressions::set`'s values) for the newest note
    /// struck on `key`, at `frame` of the next block: every voice of that note takes it (a blend
    /// pair's, the unison's), an older note of the key in its release does not, nor one stolen
    /// and fading. The resonance
    /// bank and the noises ignore it. With no note on the key nothing happens.
    pub fn express(&mut self, key: u8, kind: Kind, value: f64, frame: usize) {
        let newest = self
            .voices
            .iter()
            .filter(|v| v.active && v.key == key)
            .map(|v| v.age)
            .max();
        // The newest note stolen and fading takes nothing, and no older note takes its place.
        let lands = self
            .voices
            .iter()
            .any(|v| Some(v.age) == newest && v.counts_on(key));
        if let (Some(age), true) = (newest, lands) {
            let event = PendingExpression {
                key,
                age,
                kind,
                value,
            };
            self.expressions.push(self.clock + frame as u64, event);
        }
    }

    /// The sustain pedal (CC64, 0..1) at `frame` of the next block. A dense lane is coalesced
    /// (`grid::GRID`): the first change of a window lands on its own frame, the later ones fold
    /// into its last value, applied at the window's end. Events come in order of frame. A note
    /// event after this call sees the value given here, even inside such a window.
    pub fn set_pedal(&mut self, value: f64, frame: usize) {
        let value = value.clamp(0.0, 1.0) as f32;
        self.pedal_ahead = value;
        self.lane.push(self.clock + frame as u64, value);
    }

    /// Fades the quietest note out at `frame` (the oldest of equally quiet ones) and stops
    /// counting it, so the new note has a place.
    fn steal(&mut self, frame: usize) {
        let victim = self
            .voices
            .iter()
            .filter(|v| v.counted_role() == Some(Role::Main))
            .min_by(|a, b| a.level().total_cmp(&b.level()).then(a.age.cmp(&b.age)))
            .map(|v| v.age);
        if let Some(age) = victim {
            self.fade_voices(frame, self.fade_frames, |v| v.age == age);
        }
    }

    /// A free slot; with none (more steals inside one fade than the polyphony), the stolen
    /// voice furthest through its fade is cut; `None` when there is no stolen voice either.
    fn free_slot(&self) -> Option<usize> {
        self.voices.iter().position(|v| !v.active).or_else(|| {
            self.voices
                .iter()
                .enumerate()
                .filter(|(_, v)| v.stolen)
                .min_by(|(_, a), (_, b)| a.level().total_cmp(&b.level()))
                .map(|(i, _)| i)
        })
    }

    /// Writes the next frames, replacing what the buffers held; they should be one length, and
    /// the shorter sets how many frames are rendered. The block is cut where a pedal or key
    /// event lands and, while the resonance is on and something sounds or Width glides, on every
    /// grid line (`grid::GRID`), so a block cut anywhere renders the same samples. On a stereo
    /// set the voices with a note pan or pressure render after the side stage (`Voice::
    /// classify_cut`), so Width does not move a note's own placement.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        left.fill(0.0);
        right.fill(0.0);
        let frames = left.len().min(right.len());
        let (left, right) = (&mut left[..frames], &mut right[..frames]);
        let end = self.clock + frames as u64;
        self.lane.close_until(end);
        self.resonance.close_until(end);
        let mut at = 0;
        while at < left.len() {
            let now = self.clock + at as u64;
            while let Some((_, value)) = self.lane.pop_before(now + 1) {
                self.apply_pedal(value);
            }
            while let Some((_, e)) = self.expressions.pop_before(now + 1) {
                for v in self.voices.iter_mut() {
                    if v.active && v.key == e.key && v.age == e.age {
                        v.express(e.kind, e.value);
                    }
                }
            }
            self.resonance.apply_due(now);
            if let Some(noise) = &mut self.noise {
                noise.start_due(now);
            }
            if self.width.begin(now) {
                self.resonance.set_width(self.width.current().min(1.0));
            }
            let grid = self.resonance.wants_grid(&self.voices);
            if grid {
                self.resonance.refresh(&self.voices, self.pedal);
            }
            let mut stop = end;
            for next in [
                self.lane.next_frame(),
                self.resonance.next_event(),
                self.expressions.next_frame(),
            ]
            .into_iter()
            .flatten()
            {
                stop = stop.min(next.max(now + 1));
            }
            if let Some(next) = self.noise.as_ref().and_then(NoiseBank::next_event) {
                stop = stop.min(next.max(now + 1));
            }
            // The grid's lines cut a block while the bank runs or Width glides.
            if grid || self.width.moving() {
                stop = stop.min(grid::next_line(now));
            }
            let cut = (stop - self.clock) as usize;
            let widths = self.width.ramp(now);
            for v in self.voices.iter_mut().filter(|v| v.active) {
                v.classify_cut(self.stereo);
            }
            self.render_voices(&mut left[at..cut], &mut right[at..cut], widths, false);
            if self.stereo {
                width::apply_side(&mut left[at..cut], &mut right[at..cut], widths);
                // A panned or swelling note narrows itself, then takes its balance: its Pan is
                // its placement at every Width.
                self.render_voices(&mut left[at..cut], &mut right[at..cut], widths, true);
            }
            if grid {
                self.resonance.feed(&mut left[at..cut], &mut right[at..cut]);
            }
            // The noises come last: not fed to the bank, not in the side stage (their own pan
            // is their placement).
            if let Some(noise) = &mut self.noise {
                noise.render(&mut left[at..cut], &mut right[at..cut]);
            }
            at = cut;
        }
        // After every cut: the chain keeps per-sample state, so the cuts do not show.
        if let Some(fx) = &mut self.fx {
            fx.process(left, right);
        }
        self.clock = end;
    }

    fn render_voices(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        widths: width::Ramp,
        after_side: bool,
    ) {
        if left.is_empty() {
            return;
        }
        let voices = self.voices.iter_mut();
        for v in voices.filter(|v| v.active && v.renders_after_side() == after_side) {
            self.tally.remove(v);
            v.render(
                &self.set.roots[v.root].samples[v.layer],
                left,
                right,
                widths,
                self.sample_rate,
            );
            self.tally.add(v);
        }
        debug_assert_eq!(self.tally, Tally::recount(&self.voices));
    }

    /// Moves the pedal for every voice: the released ones re-derive their fall.
    fn apply_pedal(&mut self, value: f32) {
        if value == self.pedal {
            return;
        }
        self.pedal = value;
        if let Some(noise) = &mut self.noise {
            noise.pedal(value);
        }
        for v in self.voices.iter_mut().filter(|v| v.active) {
            v.set_pedal(value, self.sample_rate);
        }
    }

    /// Silences every note and restores the start-up state (Touch is a parameter and stays).
    pub fn reset(&mut self) {
        self.voices.fill(Voice::idle());
        self.tally = Tally::default();
        self.next_age = 0;
        self.pedal = 0.0;
        self.pedal_ahead = 0.0;
        self.soft = 0.0;
        self.lane.clear();
        self.expressions.clear();
        if let Some(noise) = &mut self.noise {
            noise.reset();
        }
        self.resonance.reset();
        if let Some(fx) = &mut self.fx {
            fx.reset();
        }
        self.variation.reset();
        self.width.snap();
        self.resonance.set_width(self.width.current().min(1.0));
        self.clock = 0;
    }
}
