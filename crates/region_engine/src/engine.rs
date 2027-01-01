//! An instrument playing: events in, stereo out, sample-accurate and without
//! an allocation or lock after [`Engine::new`]. The [`Chooser`] says which
//! regions an event starts; what each start silences is here, as sfizz's
//! `Instrument` and `VoiceManager` do it.

use std::sync::Arc;

use note_expression::{Kind, NoteExpressions, Tilt};
use resampling::SincBank;
use xorshift::XorShift64Star;

use crate::output::Output;
use crate::part::PARTS;
use crate::routes::NOTE_SOURCES;
use crate::voice::{Birth, Extra, Origin, Voice, HALF_WIDTH};
use crate::{
    Bank, Chooser, LoopMode, Part, Playback, Region, SoundData, Start, Starts, Trigger,
    MAX_OWED_RELEASES, NO_LIMIT, POLY_PRESSURE,
};

/// Voices that sound at once. As many again may be fading out.
pub const MAX_VOICES: usize = 256;

/// Velocities and controller values are 0 to 1. An id of -1 is none, and on
/// the way out matches any.
#[derive(Clone, Copy, Debug)]
pub enum Event {
    NoteOn {
        key: u8,
        velocity: f32,
        id: i64,
    },
    NoteOff {
        key: u8,
        id: i64,
    },
    /// Bend and channel pressure too, as [`BEND`](crate::BEND) and
    /// [`PRESSURE`](crate::PRESSURE).
    Controller {
        number: u16,
        value: f32,
    },
    /// A key of `None` is any. A `lopolyaft` condition reads the hit's own key's, a route
    /// on [`POLY_PRESSURE`](crate::POLY_PRESSURE) the latest of any.
    PolyPressure {
        key: Option<u8>,
        value: f32,
    },
    /// CC 121. A release sample that waited for a pedal is usually lost,
    /// because its note is released at once.
    ResetControllers,
    Program(u8),
    /// A note's own expression, in a host's ranges. A key of `None` is any.
    Expression {
        key: Option<u8>,
        id: i64,
        kind: Kind,
        value: f64,
    },
    /// Releases every note, pedals or not; a `one_shot` plays on.
    AllNotesOff,
    /// Fades everything at once.
    AllSoundOff,
    /// Back to as loaded, silent at once.
    Reset,
}

/// One instrument. Never drop it on the audio thread: that frees its sounds.
/// To swap it for another, call [`Engine::release_all`] and keep rendering it;
/// at the next swap send it [`Event::AllSoundOff`].
pub struct Engine {
    chooser: Chooser,
    sounds: Vec<Arc<SoundData>>,
    /// Per region; `None` when its sound is not there.
    playbacks: Vec<Option<Playback>>,
    tables: SincBank,
    pub(crate) voices: Vec<Voice>,
    /// The [`Extra`]s no voice has: one per place in `voices` when a region
    /// needs them, else none.
    // Boxed, so that lending one moves a pointer and no more.
    #[allow(clippy::vec_box)]
    spare: Vec<Box<Extra>>,
    starts: Starts,
    /// The release regions of a note another start silenced.
    choked: Starts,
    /// The id of each key's last note-on, for its release voices.
    ids: [i64; 128],
    rate: f32,
    frames: u64,
    age: u64,
    steals: u64,
    /// What `random` and `note_random` start from, and start from again at a reset.
    seed: u64,
    random: XorShift64Star,
    neutral: (NoteExpressions, Tilt),
    /// Controllers 131 to 141 as the last note-on left them.
    note: [f32; NOTE_SOURCES],
    note_random: XorShift64Star,
    last_key: Option<u8>,
    alternate: bool,
    parts: [Part; PARTS],
    /// Per part, its regions set a polyphony: the hit limit is not read.
    own_polyphony: [bool; PARTS],
    output: Output,
}

/// Sounding and not on its way out.
fn live(voice: &Voice) -> bool {
    !voice.done && voice.off.is_none()
}

/// Whether a note-off leaves a voice of `region` alone.
fn plays_out(region: &Region, part: &Part) -> bool {
    part.run || (part.envelope.is_none() && region.sound.loop_mode == LoopMode::OneShot)
}

fn id_fits(voice: &Voice, id: i64) -> bool {
    id < 0 || voice.id < 0 || voice.id == id
}

/// The voices' and the notes' random series of an engine of `seed`.
fn random_series(seed: u64) -> (XorShift64Star, XorShift64Star) {
    (
        XorShift64Star::new(seed ^ xorshift::GOLDEN_GAMMA),
        XorShift64Star::new(seed.rotate_left(32) ^ xorshift::GOLDEN_GAMMA),
    )
}

fn neutral(sample_rate: f32) -> (NoteExpressions, Tilt) {
    (NoteExpressions::new(sample_rate), Tilt::new(sample_rate))
}

impl Engine {
    /// A region whose sound index is not in `sounds` stays silent. An `Arc` given is shared
    /// with whoever else holds it.
    pub fn new<S: Into<Arc<SoundData>>>(
        bank: Bank,
        sounds: Vec<S>,
        sample_rate: f32,
        seed: u64,
    ) -> Self {
        let sounds: Vec<Arc<SoundData>> = sounds.into_iter().map(Into::into).collect();
        let playbacks = bank
            .regions()
            .iter()
            .map(|r| {
                let data = sounds.get(r.sound.index as usize)?;
                Some(Playback::new(&r.sound, data))
            })
            .collect();
        let needed = bank.regions().iter().any(Region::needs_extra);
        let spare = (0..if needed { 2 * MAX_VOICES } else { 0 })
            .map(|_| Box::default())
            .collect();
        let mut own_polyphony = [false; PARTS];
        for r in bank.regions() {
            let limits = [r.polyphony, r.group_polyphony, r.note_polyphony];
            own_polyphony[usize::from(r.part)] |= limits != [NO_LIMIT; 3];
        }
        Engine {
            spare,
            chooser: Chooser::new(bank, seed),
            sounds,
            playbacks,
            tables: SincBank::new(HALF_WIDTH),
            voices: Vec::with_capacity(2 * MAX_VOICES),
            starts: Starts::with_capacity(MAX_OWED_RELEASES),
            choked: Starts::with_capacity(MAX_OWED_RELEASES),
            ids: [-1; 128],
            rate: sample_rate,
            frames: 0,
            age: 0,
            steals: 0,
            seed,
            random: random_series(seed).0,
            neutral: neutral(sample_rate),
            note: [0.0; NOTE_SOURCES],
            note_random: random_series(seed).1,
            last_key: None,
            // sfizz's first note hears 1.
            alternate: true,
            parts: [Part::default(); PARTS],
            own_polyphony,
            output: Output::new(sample_rate),
        }
    }

    /// What `part`'s regions play with from the next frame on.
    pub fn set_part(&mut self, part: u8, values: Part) {
        self.parts[usize::from(part)] = values.sanitized();
    }

    /// Fades every voice of `part` over 6 ms: a host's choke. Whether one was sounding.
    pub fn cut_part(&mut self, part: u8) -> bool {
        let regions = self.chooser.bank().regions();
        let mut sounding = false;
        for voice in &mut self.voices {
            if !voice.done && regions[voice.region as usize].part == part {
                sounding = true;
                voice.cut();
            }
        }
        sounding
    }

    /// Before a note's starts: what gives way to its parts' hit limit. A start whose sound
    /// is not there counts for none.
    fn hit(&mut self) {
        let mut done = [false; PARTS];
        for i in 0..self.starts.list().len() {
            let region = self.starts.list()[i].region as usize;
            let part = self.chooser.bank().regions()[region].part;
            if self.playbacks[region].is_none()
                || std::mem::replace(&mut done[usize::from(part)], true)
            {
                continue;
            }
            self.limit_hits(part);
        }
    }

    /// Fades the voices of the other parts in `part`'s choke group over 6 ms: for a hit of
    /// `part`, before its note-on, whether or not anything of it sounds.
    pub fn choke(&mut self, part: u8) {
        let group = self.parts[usize::from(part)].choke;
        if group == 0 {
            return;
        }
        let regions = self.chooser.bank().regions();
        for voice in &mut self.voices {
            let other = regions[voice.region as usize].part;
            if !voice.done && other != part && self.parts[usize::from(other)].choke == group {
                voice.cut();
            }
        }
    }

    /// Makes room for one hit more: the oldest note-ons among `part`'s note voices fade.
    fn limit_hits(&mut self, part: u8) {
        let limit = self.parts[usize::from(part)].hit_limit;
        if limit == NO_LIMIT || self.own_polyphony[usize::from(part)] {
            return;
        }
        let regions = self.chooser.bank().regions();
        let hit = |v: &Voice| {
            live(v) && v.origin == Origin::Note && regions[v.region as usize].part == part
        };
        // The newest `limit - 1` events stay, from the newest down; all older go.
        let mut kept = u64::MAX;
        for _ in 1..limit.max(1) {
            let hits = self.voices.iter().filter(|v| hit(v) && v.event < kept);
            let Some(next) = hits.map(|v| v.event).max() else {
                return;
            };
            kept = next;
        }
        for voice in &mut self.voices {
            if hit(voice) && voice.event < kept {
                voice.cut();
            }
        }
    }

    /// Tone: a low pass at `cutoff` Hz over all voices; 20 kHz and up is open.
    pub fn set_tone(&mut self, cutoff: f32) {
        self.output.set_tone(cutoff);
    }

    /// Level, a gain on everything.
    pub fn set_level(&mut self, gain: f32) {
        self.output.set_level(gain);
    }

    /// For `activate`: every voice and held key is dropped, the sounds and the
    /// knobs stay.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.rate = sample_rate;
        self.output.set_sample_rate(sample_rate);
        self.neutral = neutral(sample_rate);
        self.drop_voices();
        self.chooser.all_notes_off();
    }

    /// Every voice gone at once.
    fn drop_voices(&mut self) {
        let lent = self.voices.drain(..).filter_map(|v| v.extra);
        self.spare.extend(lent);
    }

    /// Takes `event` at the frame the next [`Engine::render`] starts with: the
    /// caller cuts its block at its events.
    pub fn event(&mut self, event: Event) {
        let now = self.frames as f64 / f64::from(self.rate);
        match event {
            Event::NoteOn { key, velocity, id } => {
                if let Some(last) = self.ids.get_mut(key as usize) {
                    *last = id;
                }
                self.note_values(key, velocity);
                self.chooser.note_on(key, velocity, now, &mut self.starts);
                self.hit();
                self.play_starts();
            }
            Event::NoteOff { key, id } => {
                self.chooser.note_off(key, now, &mut self.starts);
                // The release samples first: they ask for the note's voice.
                self.play_starts();
                let regions = self.chooser.bank().regions();
                for voice in &mut self.voices {
                    let held = voice.origin == Origin::Note && voice.key_down;
                    if held && voice.key == key && id_fits(voice, id) {
                        voice.key_down = false;
                        let region = &regions[voice.region as usize];
                        let part = &self.parts[usize::from(region.part)];
                        voice.one_shot = plays_out(region, part);
                        if part.run {
                            // A loop it was born with ends, or it would ring for ever.
                            voice.play_once();
                        }
                    }
                }
                self.release_let_go();
            }
            Event::PolyPressure { key, value } => self.controller(POLY_PRESSURE, value, key),
            Event::Controller { number, value } => self.controller(number, value, None),
            Event::ResetControllers => {
                self.chooser.reset_controllers();
                self.release_let_go();
            }
            Event::Program(program) => self.chooser.program(program),
            Event::Expression {
                key,
                id,
                kind,
                value,
            } => {
                // Without an id it is the key's newest note, and what its note-off started:
                // a hit still ringing keeps its own.
                let newest = key.filter(|_| id < 0).and_then(|key| {
                    let notes =
                        (self.voices.iter()).filter(|v| v.origin == Origin::Note && v.key == key);
                    notes.map(|v| v.event).max()
                });
                let regions = self.chooser.bank().regions();
                for voice in &mut self.voices {
                    let of_newest = newest.is_none_or(|event| {
                        voice.event == event || voice.origin != Origin::Note && voice.event > event
                    });
                    // Where a region reads the poly pressure, a squeeze chooses or stops: it
                    // is no swell.
                    let conditions = &regions[voice.region as usize].conditions;
                    let read =
                        kind == Kind::Pressure && conditions.iter().any(|c| c.0 == POLY_PRESSURE);
                    let meant = of_newest && key.is_none_or(|k| k == voice.key);
                    if meant && !read && id_fits(voice, id) {
                        voice.express(kind, value);
                    }
                }
            }
            Event::AllNotesOff => self.release_notes(false),
            Event::AllSoundOff => {
                self.chooser.all_notes_off();
                self.voices.iter_mut().for_each(Voice::cut);
            }
            Event::Reset => {
                self.chooser.reset();
                self.drop_voices();
                (self.last_key, self.alternate) = (None, true);
                (self.random, self.note_random) = random_series(self.seed);
                self.output.rest();
            }
        }
    }

    /// A controller's new value; `key` for a poly pressure of one key.
    fn controller(&mut self, number: u16, value: f32, key: Option<u8>) {
        let now = self.frames as f64 / f64::from(self.rate);
        self.chooser
            .controller(number, value, key, now, &mut self.starts);
        self.play_starts();
        self.release_let_go();
    }

    /// What a note's own controllers say, as sfizz draws them: once per note,
    /// for all its regions.
    fn note_values(&mut self, key: u8, velocity: f32) {
        let from = self.last_key.replace(key);
        let delta = from.map_or(0.0, |k| f32::from(key) - f32::from(k));
        let random = self.note_random.next_f32();
        let bipolar = 2.0 * self.note_random.next_f32() - 1.0;
        self.note = [
            velocity,
            0.0, // The release velocity is not given.
            f32::from(key) / 127.0,
            f32::from(u8::from(self.chooser.any_held())),
            random,
            bipolar,
            f32::from(u8::from(self.alternate)),
            0.0,
            0.0,
            delta,
            delta.abs(),
        ];
        self.alternate = !self.alternate;
    }

    /// Fills `left` and `right` with the next frames.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        left.fill(0.0);
        right.fill(0.0);
        let (live, regions) = (self.chooser.live(), self.chooser.bank().regions());
        for voice in &mut self.voices {
            let data = &self.sounds[voice.sound()];
            let region = &regions[voice.region as usize];
            voice.render(
                region,
                (live, &self.parts[usize::from(region.part)]),
                data,
                &self.tables,
                &mut left[..frames],
                &mut right[..frames],
            );
        }
        let spare = &mut self.spare;
        self.voices.retain_mut(|v| {
            if v.done {
                spare.extend(v.extra.take());
            }
            !v.done
        });
        self.output
            .process(&mut left[..frames], &mut right[..frames]);
        self.frames += frames as u64;
    }

    /// Nothing sounds: the plugin may sleep.
    pub fn silent(&self) -> bool {
        self.voices.is_empty() && !self.output.ringing()
    }

    /// The key switch in force.
    pub fn switch(&self) -> Option<u8> {
        self.chooser.switch()
    }

    /// Voices taken because [`MAX_VOICES`] were sounding.
    pub fn steals(&self) -> u64 {
        self.steals
    }

    /// Every note goes into its release now, for good: this instrument is
    /// being swapped out.
    pub fn release_all(&mut self) {
        self.release_notes(true);
    }

    fn release_notes(&mut self, one_shots: bool) {
        self.chooser.all_notes_off();
        let regions = self.chooser.bank().regions();
        for voice in &mut self.voices {
            voice.key_down = false;
            let region = &regions[voice.region as usize];
            let part = &self.parts[usize::from(region.part)];
            if one_shots || !(voice.one_shot || plays_out(region, part)) {
                voice.release(region, part);
            }
        }
    }

    /// Releases the voices whose key is up and that no pedal holds, as their part's values
    /// say now.
    fn release_let_go(&mut self) {
        let regions = self.chooser.bank().regions();
        for voice in &mut self.voices {
            let waits = voice.origin == Origin::Note && !voice.key_down && !voice.one_shot;
            if waits
                && voice.off.is_none()
                && !self
                    .chooser
                    .pedal_holds(voice.region, usize::from(voice.key))
            {
                let region = &regions[voice.region as usize];
                let part = &self.parts[usize::from(region.part)];
                if part.run {
                    voice.play_once();
                } else if !plays_out(region, part) {
                    voice.release(region, part);
                }
            }
        }
    }

    fn play_starts(&mut self) {
        for i in 0..self.starts.list().len() {
            self.start(self.starts.list()[i], true);
        }
    }

    /// What a start silences, then its voice. `release_samples`: a note it
    /// silences starts its release regions, once per key, which then start
    /// none in turn.
    fn start(&mut self, start: Start, release_samples: bool) {
        let playback = self.playbacks[start.region as usize];
        // Without a sound only a controller's start does anything: it silences.
        if playback.is_none() && start.key.is_some() {
            return;
        }
        let regions = self.chooser.bank().regions();
        let region = &regions[start.region as usize];
        // A release sample needs its note still sounding; without it, it
        // silences nothing either. `release_key` does not ask.
        if region.trigger == Trigger::Release
            && playback.is_some()
            && !self
                .voices
                .iter()
                .any(|v| !v.done && v.origin == Origin::Note && Some(v.key) == start.key)
        {
            return;
        }
        let key = start.key.unwrap_or(region.pitch.key_center);
        let (group, note_limit, self_mask) =
            (region.group, region.note_polyphony, region.self_mask);
        let (limit, group_limit) = (region.polyphony, region.group_polyphony);

        // Per key of a note silenced here, its newest voice's age and velocity.
        let mut silenced = [None::<(u64, f32)>; 128];
        if start.chokes {
            for voice in &mut self.voices {
                let other = &regions[voice.region as usize];
                let chokes = live(voice)
                    && voice.origin != Origin::Release
                    && other.off_by == Some(group)
                    && !(other.spares_own_note && voice.event == start.event);
                if !chokes {
                    continue;
                }
                // Only a note's key is one of the 128.
                if voice.origin == Origin::Note && start.key.is_some() {
                    let note = &mut silenced[usize::from(voice.key)];
                    if note.is_none_or(|(age, _)| voice.age > age) {
                        *note = Some((voice.age, voice.velocity));
                    }
                }
                voice.end(other, &self.parts[usize::from(other.part)], other.off_mode);
            }
        }
        for (k, note) in silenced.into_iter().enumerate() {
            let Some((_, velocity)) = note.filter(|_| release_samples) else {
                continue;
            };
            let now = self.frames as f64 / f64::from(self.rate);
            self.chooser
                .released(k as u8, velocity, now, &mut self.choked);
            for i in 0..self.choked.list().len() {
                self.start(self.choked.list()[i], false);
            }
        }

        let Some(playback) = playback else {
            return;
        };
        // With the self-mask the softest goes, and none louder than the new
        // note; without it the oldest.
        self.keep_under(
            note_limit,
            |v, r| v.key == key && r.group == group,
            |v| !self_mask || v.velocity <= start.velocity,
            |v| if self_mask { v.velocity } else { 0.0 },
        );
        self.keep_under(limit, |v, _| v.region == start.region, |_| true, |_| 0.0);
        self.keep_under(group_limit, |_, r| r.group == group, |_| true, |_| 0.0);
        self.make_room();

        let region = &self.chooser.bank().regions()[start.region as usize];
        let birth = Birth {
            region,
            data: &self.sounds[region.sound.index as usize],
            playback,
            start,
            id: start.key.map_or(-1, |k| self.ids[usize::from(k)]),
            age: self.age,
            rate: self.rate,
            expressions: self.neutral,
            live: self.chooser.live(),
            note: self.note,
            part: &self.parts[usize::from(region.part)],
            extra: region.needs_extra().then(|| self.spare.pop()).flatten(),
        };
        self.age += 1;
        self.voices.push(Voice::new(birth, &mut self.random));
    }

    /// A polyphony: while `limit` voices or more that `counts` accepts sound,
    /// ends one that `may_go`, the lowest by `rank`, then the oldest, together
    /// with every voice of its note.
    fn keep_under(
        &mut self,
        limit: u32,
        counts: impl Fn(&Voice, &Region) -> bool,
        may_go: impl Fn(&Voice) -> bool,
        rank: impl Fn(&Voice) -> f32,
    ) {
        if limit == NO_LIMIT {
            return;
        }
        let regions = self.chooser.bank().regions();
        let counted = |v: &&Voice| live(v) && counts(v, &regions[v.region as usize]);
        while self.voices.iter().filter(counted).count() >= limit.max(1) as usize {
            let victim = self
                .voices
                .iter()
                .filter(counted)
                .filter(|v| may_go(v))
                .min_by(|a, b| rank(a).total_cmp(&rank(b)).then(a.age.cmp(&b.age)));
            let Some(event) = victim.map(|v| v.event) else {
                break;
            };
            for voice in &mut self.voices {
                if live(voice) && voice.event == event {
                    let region = &regions[voice.region as usize];
                    voice.end(
                        region,
                        &self.parts[usize::from(region.part)],
                        region.off_mode,
                    );
                }
            }
        }
    }

    /// A place among the sounding voices and among the fading ones.
    fn make_room(&mut self) {
        if self.voices.iter().filter(|v| live(v)).count() >= MAX_VOICES {
            // The quietest in release, else the oldest.
            let victim = self.voices.iter_mut().filter(|v| live(v)).min_by(|a, b| {
                let loud = |v: &Voice| if v.released() { v.loudness() } else { 0.0 };
                (!a.released(), loud(a), a.age)
                    .partial_cmp(&(!b.released(), loud(b), b.age))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            if let Some(victim) = victim {
                victim.cut();
                self.steals += 1;
            }
        }
        // Cut the one furthest in its fade while the fading places are over.
        let fading = |v: &Voice| !v.done && v.off.is_some();
        while self.voices.iter().filter(|v| fading(v)).count() > MAX_VOICES {
            let furthest = self.voices.iter_mut().filter(|v| fading(v)).max_by(|a, b| {
                let done = |v: &Voice| v.off.map_or(0.0, |o| o.age as f32 / o.length as f32);
                done(a).total_cmp(&done(b)).then(b.age.cmp(&a.age))
            });
            if let Some(furthest) = furthest {
                furthest.done = true;
            }
        }
        // The last one into the gap: a full engine would otherwise move half
        // its voices at every start. Events come in the same order however the
        // blocks are cut, so the order they leave is the same too.
        let mut i = 0;
        while i < self.voices.len() {
            if self.voices[i].done {
                let gone = self.voices.swap_remove(i);
                self.spare.extend(gone.extra);
            } else {
                i += 1;
            }
        }
    }
}
