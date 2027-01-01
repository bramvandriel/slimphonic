//! One sounding region: its sound at its pitch, under its envelope, placed by
//! sfizz's pan, width and position. The envelope is stepped once per [`CELL`]
//! frames of the voice's own life, so a block cut anywhere renders the same
//! bits; an event cuts a cell short at its frame. Nothing here allocates.

use std::f32::consts::FRAC_PI_2;

use envelope::{shape_curve_inverse, AdsrParams, Envelope, Fall, Stage, MIN_EXP_STAGE_SECS};
use note_expression::{Kind, NoteExpressions, Tilt};
use resampling::SincBank;
use xorshift::XorShift64Star;

use crate::filter::{moved, moved_band, VoiceFilter};
use crate::lfo::{LfoState, MAX_LFOS};
use crate::routes::{Live, Sources, Sums, NOTE_SOURCES};
use crate::SFZ_OFF_SHAPE;
use crate::{Eg, Filter, OffMode, Part, Playback, Playhead, Region, SoundData};
use crate::{Start, Target};

/// Frames per envelope step.
pub(crate) const CELL: usize = 16;
pub(crate) const HALF_WIDTH: usize = 8;
const TAPS: usize = 2 * HALF_WIDTH;
/// Frames the kernel reads before the playhead's frame.
const BEFORE: usize = HALF_WIDTH - 1;
/// Frames of a sound on the stack at a time: 16 output frames at ratio 16,
/// fewer at a higher one.
const BUFFER: usize = 288;
/// The slowest and fastest a sound is read.
const MIN_RATIO: f64 = 1e-6;
const MAX_RATIO: f64 = 64.0;
/// A sustain at or under this ends by itself once the decay is there, as
/// sfizz's `sustainFreeRunningThreshold` has it.
const FREE_SUSTAIN: f32 = 0.0032;
/// sfizz's `off_mode=fast`, and the fade of a stolen voice.
pub(crate) const OFF_SECS: f32 = 0.006;
/// sfizz's ramp to a controller's new value.
const STEP_SECS: f32 = 128.0 / 48_000.0;

/// What started a voice: only a note's own answer to note-off and pedals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Note,
    Release,
    Controller,
}

/// A voice on its way out, silenced or stolen.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Off {
    /// Output frames since, and how many it takes.
    pub age: u32,
    pub length: u32,
}

/// What a voice is started from.
pub(crate) struct Birth<'a> {
    pub region: &'a Region,
    pub data: &'a SoundData,
    pub playback: Playback,
    pub start: Start,
    pub id: i64,
    pub age: u64,
    pub rate: f32,
    pub expressions: (NoteExpressions, Tilt),
    pub live: Live<'a>,
    pub note: [f32; NOTE_SOURCES],
    /// The region's part.
    pub part: &'a Part,
    /// For a region that needs one.
    pub extra: Option<Box<Extra>>,
}

/// What a voice needs only for a region with LFOs, modulation envelopes or
/// EQ: the engine makes them once and lends them, so that no other voice
/// carries it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Extra {
    lfos: [LfoState; MAX_LFOS],
    /// What the routes add to the LFOs' rates.
    lfo_rate: [f32; MAX_LFOS],
    egs: [Option<ModEg>; 2],
    eq: [Option<VoiceFilter>; 3],
}

#[derive(Clone, Copy)]
struct ModEg {
    env: Envelope,
    /// As `Voice::env_before`.
    before: Envelope,
    params: AdsrParams,
}

impl ModEg {
    fn advance(&mut self, secs: f32) -> f32 {
        self.env.advance(secs, &self.params)
    }
}

pub(crate) struct Voice {
    pub extra: Option<Box<Extra>>,
    pub region: u32,
    pub key: u8,
    pub id: i64,
    pub velocity: f32,
    pub event: u64,
    /// Larger is newer.
    pub age: u64,
    pub origin: Origin,
    /// Until the note-off, whatever the pedals do after it.
    pub key_down: bool,
    /// Let go where a note-off leaves it alone: it plays out, whatever its part says later.
    pub one_shot: bool,
    sound: u32,
    playback: Playback,
    head: Playhead,
    /// Frames of the sound per output frame.
    ratio: f64,
    /// `ratio` without the routes.
    base_ratio: f64,
    /// The gain without the routes: dB, and the velocity's factor.
    gain_db: f32,
    loudness_factor: f32,
    stereo: bool,
    sources: Sources,
    /// What a sample and hold draws from.
    seed: u64,
    filters: [Option<VoiceFilter>; 2],
    /// The envelope's release time; `params` has it by the part's factor.
    release_secs: f32,
    /// The envelope is the part's: the region's controllers leave it alone.
    own_eg: bool,
    /// The part's cents that `ratio_to` was made with, and the gains of `matrix_to`.
    tuned: f32,
    gains: [f32; 2],
    /// The sums that `matrix_to` and `ratio_to` were made of.
    placed: [f32; 6],
    /// Where `matrix` and `ratio` are going, by how much per frame, and the
    /// frames left (0: they are there).
    matrix_to: [f32; 4],
    matrix_step: [f32; 4],
    ratio_to: f64,
    ratio_step: f64,
    /// The fastest `ratio` gets in the cell under way.
    cell_ratio: f64,
    ramp: u32,
    rate: f32,
    /// Output frames of `delay` left: the sound stands still.
    wait: u32,
    /// Output frames of `ampeg_delay` left: the sound runs, unheard.
    silent: u32,
    sounded: bool,
    env: Envelope,
    /// As it was at this cell's start, for an event that cuts the cell short.
    env_before: Envelope,
    params: AdsrParams,
    phase: usize,
    level: f32,
    step: f32,
    /// Left out from left and right in, then right out from left and right in.
    matrix: [f32; 4],
    expressions: NoteExpressions,
    tilt: Tilt,
    /// The off fade's gain, what it fell from, how far its rising curve is,
    /// that curve's factor and addend per frame, and frames left (0: none).
    fade: f32,
    fade_from: f32,
    fade_curve: f64,
    fade_rate: f64,
    fade_step: f64,
    fade_left: u32,
    pub off: Option<Off>,
    pub done: bool,
}

/// The kernel's weights over `x`; four sums side by side, so that it vectorises.
#[inline]
fn convolve(x: &[f32], weights: &[f32; TAPS]) -> f32 {
    let mut sum = [0.0f32; 4];
    for (x, w) in x.as_chunks::<4>().0.iter().zip(weights.as_chunks::<4>().0) {
        for k in 0..4 {
            sum[k] += x[k] * w[k];
        }
    }
    sum[0] + sum[1] + sum[2] + sum[3]
}

/// +3 dB, so that a centred stereo sound is 3 dB down, as a mono one is.
const MAKEUP: f32 = 1.412_537_5;

/// The region's gain with what the routes add, at most its `max_gain`.
fn summed_gain(gain_db: f32, loudness: f32, sums: &Sums, max: f32) -> f32 {
    let gain = decibel::db_to_gain(gain_db + sums.get(Target::Gain));
    let gain = gain * loudness * sums.get(Target::Amplitude);
    // No number stays one: it must not reach the mix.
    if gain.is_finite() {
        gain.min(max)
    } else {
        gain
    }
}

/// The part's gains on what goes out left and right.
fn on_outputs([ll, lr, rl, rr]: [f32; 4], [left, right]: [f32; 2]) -> [f32; 4] {
    [ll * left, lr * left, rl * right, rr * right]
}

/// sfizz's pan, width and position as one matrix, `sums` on the region's.
fn matrix(region: &Region, stereo: bool, gain: f32, sums: &Sums) -> [f32; 4] {
    let law = |x: f32| {
        let p = ((x + 1.0) * 0.5).clamp(0.0, 1.0);
        ((p * FRAC_PI_2).cos(), ((1.0 - p) * FRAC_PI_2).cos())
    };
    let amp = &region.amp;
    let (l, r) = law(amp.pan + sums.get(Target::Pan));
    if !stereo {
        return [l * gain, 0.0, 0.0, r * gain];
    }
    // Not clamped: a width past 1 widens.
    let w = (amp.width + sums.get(Target::Width) + 1.0) * 0.5;
    let (pl, pr) = law(amp.position + sums.get(Target::Position));
    let g = gain * MAKEUP;
    [
        pl * g * w * l,
        pl * g * (1.0 - w) * r,
        pr * g * (1.0 - w) * l,
        pr * g * w * r,
    ]
}

fn envelope_params(eg: &Eg, velocity: f32, routed: &[f32; 6]) -> (AdsrParams, f32) {
    let (s, v, depth) = (eg.stages, eg.velocity, eg.depth);
    let [delay, attack, hold, decay_by, sustain_by, release] = *routed;
    let at = |base: f32, more: f32, by: f32| (base + velocity * more + by).max(0.0);
    let sustain = at(s.sustain, v.sustain, sustain_by).min(1.0);
    let sustain = if sustain <= FREE_SUSTAIN {
        0.0
    } else {
        sustain
    };
    // `ampeg_decay` is the time to the bottom of the fall; the envelope takes
    // the time to the sustain.
    // The shortest fall is one of the whole, as sfizz has it.
    let mut decay = at(s.decay, v.decay, decay_by).max(MIN_EXP_STAGE_SECS);
    if sustain > 0.0 {
        decay *= match eg.shapes {
            Some([_, shape, _]) => shape_curve_inverse(1.0 - sustain, shape),
            None => (-sustain.ln() / depth).min(1.0),
        };
    }
    let (fall, [attack_shape, decay_shape, release_shape]) = match eg.shapes {
        Some(shapes) => (Fall::Shaped, shapes),
        None => (Fall::Exponential, [0.0; 3]),
    };
    let params = AdsrParams {
        attack_tension: attack_shape,
        decay_tension: decay_shape,
        release_tension: release_shape,
        attack_secs: at(s.attack, v.attack, attack),
        hold_secs: at(s.hold, v.hold, hold),
        decay_secs: decay,
        sustain_level: sustain,
        release_secs: at(s.release, v.release, release),
        fall,
        exp_depth: depth,
        release_follows_held: false,
        end_at_zero_sustain: true,
        floor_decay: false,
        ..AdsrParams::DEFAULT
    };
    (params, at(s.delay, v.delay, delay))
}

/// The filter at place `i` as it is for a voice on `key`.
fn filter_at(filter: &Filter, i: usize, key: u8, velocity: f32, sums: &Sums) -> Filter {
    let keys = f32::from(key) - f32::from(filter.key_center);
    let cents = filter.key_track * keys + filter.vel_track * velocity;
    let n = i as u8;
    let cents = cents + sums.get(Target::Cutoff(n));
    moved(filter, cents, sums.get(Target::Resonance(n)))
}

/// The sound's frames per output frame, `cents` away from `base`.
fn pitched(base: f64, cents: f32) -> f64 {
    base * (f64::from(cents) / 1200.0).exp2()
}

/// In this order: no number and 0 become the slowest, so a voice always
/// moves on.
#[allow(clippy::manual_clamp)]
fn bounded(ratio: f64) -> f64 {
    ratio.max(MIN_RATIO).min(MAX_RATIO)
}

impl Voice {
    pub fn new(birth: Birth, random: &mut XorShift64Star) -> Self {
        let (region, start, rate) = (birth.region, birth.start, birth.rate);
        let origin = match (start.key, region.trigger) {
            (None, _) => Origin::Controller,
            (_, crate::Trigger::Release | crate::Trigger::ReleaseKey) => Origin::Release,
            _ => Origin::Note,
        };
        let key = start.key.unwrap_or(region.pitch.key_center);
        let cents = f64::from(region.pitch.key_track)
            * (f64::from(key) - f64::from(region.pitch.key_center))
            + f64::from(region.pitch.tune);
        let mut base_ratio =
            (cents / 1200.0).exp2() * f64::from(birth.data.sample_rate()) / f64::from(rate);
        let mut note = birth.note;
        (note[0], note[2]) = (start.velocity, f32::from(key) / 127.0);
        let mut sources = Sources::new(note);
        let seed = birth.age.wrapping_mul(xorshift::GOLDEN_GAMMA);
        let mut extra = birth.extra;
        if let Some(x) = &mut extra {
            **x = Extra::default();
            let routed = |s: &Sources, to| s.sum(&region.routes, birth.live, to);
            for (i, lfo) in region.lfos.iter().enumerate() {
                let n = i as u8;
                let targets = [Target::LfoDelay(n), Target::LfoFade(n), Target::LfoPhase(n)];
                x.lfos[i] = LfoState::new(lfo, targets.map(|to| routed(&sources, to)), rate);
                sources.moving[i] = x.lfos[i].value(lfo, seed.wrapping_add(i as u64));
            }
            for (i, eg) in region.mod_egs.iter().enumerate() {
                let Some(eg) = eg else { continue };
                let by = std::array::from_fn(|s| routed(&sources, Target::ModEg(i as u8, s as u8)));
                let (mut params, delay) = envelope_params(eg, start.velocity, &by);
                params.delay_secs = delay;
                let mut env = Envelope::triggered();
                // As the amplitude's: no attack is full at once.
                if delay <= 0.0 && params.attack_secs <= 0.0 {
                    sources.moving[MAX_LFOS + i] = env.advance(1.0, &params);
                }
                x.egs[i] = Some(ModEg {
                    env,
                    before: env,
                    params,
                });
            }
        }
        sources.read(&region.routes, birth.live, Some(CELL as f32 / rate));
        let sums = sources.with_moving(&region.routes, birth.live);
        let part = birth.part;
        if region.pitch_random != 0.0 {
            base_ratio = pitched(base_ratio, random.next_f32() * region.pitch_random);
        }
        let ratio = pitched(base_ratio, sums.get(Target::Pitch) + part.tune);
        let filters = std::array::from_fn(|i| {
            let filter = region.filters[i].as_ref()?;
            let filter = filter_at(filter, i, key, start.velocity, &sums);
            Some(VoiceFilter::new(&filter, rate))
        });
        if let Some(x) = &mut extra {
            x.lfo_rate = sums.lfo_rates();
            for (i, band) in region.eq.iter().enumerate() {
                let Some(band) = band else { continue };
                x.eq[i] = Some(VoiceFilter::new(&moved_band(band, sums.eq(i)), rate));
            }
        }
        // A controller's value is no velocity, unless it asks for the note's.
        let loudness = match origin {
            Origin::Controller if !region.previous_velocity => 1.0,
            _ => {
                let more = sources.sum(&region.routes, birth.live, Target::Veltrack);
                region.amp.velocity_gain_by(start.velocity, more)
            }
        };
        let held_db = region.rt_decay * start.held as f32;
        let mut gain_db = region.amp.gain_db - held_db;
        if region.amp_random != 0.0 {
            gain_db += random.next_f32() * region.amp_random;
        }
        let gain = summed_gain(gain_db, loudness, &sums, region.amp.max_gain);
        let mut playback = if part.run {
            birth.playback.once()
        } else {
            birth.playback
        };
        let mut head = playback.playhead();
        if region.offset_random > 0 {
            let range = region.offset_random.saturating_add(1) as f64;
            head.position += (f64::from(random.next_f32()) * range).floor();
        }
        head.position = (head.position + f64::from(sums.get(Target::Offset)).floor()).max(0.0);
        playback.reach_back(&head);
        let mut delay = region.delay + sums.get(Target::Delay);
        if region.delay_random > 0.0 {
            delay += random.next_f32() * region.delay_random;
        }
        // A part's own envelope counts its delay itself.
        let (mut params, eg_delay) = match part.envelope {
            Some(own) => (own, 0.0),
            None => envelope_params(&region.eg, start.velocity, &sums.eg()),
        };
        let release_secs = params.release_secs;
        params.attack_secs *= part.attack;
        params.release_secs *= part.release;
        let mut env = Envelope::triggered();
        // No attack is full level on the first frame, not a short ramp.
        let level = if params.delay_secs <= 0.0 && params.attack_secs <= 0.0 {
            env.advance(1.0, &params)
        } else {
            0.0
        };
        let stereo = birth.data.channels() == 2;
        let gains = part.gains();
        let matrix = on_outputs(matrix(region, stereo, gain, &sums), gains);
        let mut voice = Voice {
            extra,
            region: start.region,
            key,
            id: birth.id,
            velocity: start.velocity,
            event: start.event,
            age: birth.age,
            origin,
            key_down: origin == Origin::Note,
            one_shot: false,
            sound: region.sound.index,
            playback,
            head,
            ratio,
            base_ratio,
            gain_db,
            loudness_factor: loudness,
            stereo,
            sources,
            seed,
            filters,
            release_secs,
            own_eg: part.envelope.is_some(),
            tuned: part.tune,
            gains,
            placed: sums.place(),
            matrix_to: matrix,
            matrix_step: [0.0; 4],
            ratio_to: ratio,
            ratio_step: 0.0,
            cell_ratio: ratio,
            ramp: 0,
            rate,
            wait: (delay.max(0.0) * rate) as u32,
            silent: (eg_delay * rate) as u32,
            sounded: false,
            env,
            env_before: env,
            params,
            phase: 0,
            level,
            step: 0.0,
            matrix,
            expressions: birth.expressions.0,
            tilt: birth.expressions.1,
            fade: 1.0,
            fade_from: 1.0,
            fade_curve: 0.0,
            fade_rate: 1.0,
            fade_step: 0.0,
            fade_left: 0,
            off: None,
            // A pan or gain that is no number must not reach the mix.
            done: !matrix.iter().all(|m| m.is_finite()),
        };
        // The LFOs run while `ampeg_delay` is silent; the envelopes are
        // stepped through it as it plays.
        voice.advance_lfos(region, voice.silent as usize);
        voice
    }

    pub fn sound(&self) -> usize {
        self.sound as usize
    }

    /// In its envelope's release.
    pub fn released(&self) -> bool {
        self.env.stage() == Stage::Release
    }

    /// What it is heard at now, for picking a voice to steal.
    pub fn loudness(&self) -> f32 {
        let widest = self.matrix.iter().fold(0.0f32, |a, m| a.max(m.abs()));
        self.level * self.fade * widest
    }

    /// Enters the envelope's release on the frame it is at. A voice still in a
    /// delay has made no sound and goes.
    pub fn release(&mut self, region: &Region, part: &Part) {
        if self.wait > 0 || self.silent > 0 {
            self.done = true;
        } else if !self.released() {
            // The envelope stands at the cell's end: take it to this frame.
            if self.phase > 0 {
                self.env = self.env_before;
                self.env
                    .advance(self.phase as f32 / self.rate, &self.params);
                self.advance_lfos(region, self.phase);
                if let Some(x) = &mut self.extra {
                    for eg in x.egs.iter_mut().flatten() {
                        eg.env = eg.before;
                        eg.advance(self.phase as f32 / self.rate);
                    }
                }
                self.phase = 0;
            }
            self.params.release_secs = self.release_secs * part.release;
            self.env.release();
            if let Some(x) = &mut self.extra {
                x.egs.iter_mut().flatten().for_each(|eg| eg.env.release());
            }
        }
    }

    fn advance_lfos(&mut self, region: &Region, frames: usize) {
        if let Some(x) = &mut self.extra {
            for (i, lfo) in region.lfos.iter().enumerate() {
                x.lfos[i].advance(lfo, x.lfo_rate[i], frames, self.rate);
            }
        }
    }

    /// Moves the envelopes a cell on and has the LFOs' and their values of
    /// there for the ramp to it.
    fn look_ahead(&mut self, region: &Region) {
        let Some(x) = &mut self.extra else { return };
        for (i, lfo) in region.lfos.iter().enumerate() {
            let mut ahead = x.lfos[i];
            ahead.advance(lfo, x.lfo_rate[i], CELL, self.rate);
            let seed = self.seed.wrapping_add(i as u64);
            self.sources.moving[i] = ahead.value(lfo, seed);
        }
        for (i, eg) in x.egs.iter_mut().enumerate() {
            if let Some(eg) = eg {
                eg.before = eg.env;
                self.sources.moving[MAX_LFOS + i] = eg.advance(CELL as f32 / self.rate);
            }
        }
    }

    /// Silenced or stolen: ends the way `mode` says, at once if not yet heard.
    pub fn end(&mut self, region: &Region, part: &Part, mode: OffMode) {
        if self.off.is_some() {
            return;
        }
        if !self.sounded {
            self.done = true;
            return;
        }
        let secs = match mode {
            OffMode::Fast => self.fade_over(OFF_SECS, region.off_shape),
            OffMode::Normal => {
                self.release(region, part);
                self.params.release_secs
            }
            OffMode::Time(t) => self.fade_over(t.max(OFF_SECS), region.off_shape),
        };
        self.go_off(secs);
    }

    /// All sound off, and a stolen voice: fades at once, whatever it was
    /// doing and whatever its `off_shape` says, as sfizz's fast off.
    pub fn cut(&mut self) {
        if !self.sounded {
            self.done = true;
            return;
        }
        let secs = self.fade_over(OFF_SECS, SFZ_OFF_SHAPE);
        self.go_off(secs);
    }

    fn go_off(&mut self, secs: f32) {
        self.off = Some(Off {
            age: 0,
            length: ((secs * self.rate) as u32).max(1),
        });
    }

    /// sfizz's fall over `secs` by `shape`, on top of the envelope; a shorter
    /// fade already running is kept.
    fn fade_over(&mut self, secs: f32, shape: f32) -> f32 {
        let frames = ((secs * self.rate).round() as u32).max(1);
        if self.fade_left == 0 || frames < self.fade_left {
            self.fade_left = frames;
            let n = f64::from(frames);
            // In this order: no number becomes a bound.
            #[allow(clippy::manual_clamp)]
            let s = f64::from(shape.max(-30.0).min(30.0));
            // As sfizz, the rising curve is what runs: the falling one would
            // grow its own rounding where the shape is positive.
            (self.fade_rate, self.fade_step) = if s.abs() < 1e-3 {
                (1.0, 1.0 / n)
            } else {
                ((s / n).exp(), (s / n).exp_m1() / s.exp_m1())
            };
            (self.fade_from, self.fade_curve) = (self.fade, 0.0);
        }
        secs
    }

    /// Without its loop from here on, and let go for good.
    pub fn play_once(&mut self) {
        (self.playback, self.one_shot) = (self.playback.once(), true);
    }

    pub fn express(&mut self, kind: Kind, value: f64) {
        self.expressions.set(kind, value);
    }

    /// At a cell's start: if the part's tune, gain or pan or a source of a route
    /// has moved, or an LFO or envelope runs, ramps to what they say now: over
    /// sfizz's 128 frames at 48 kHz for a step, over a cell while a glide or one
    /// of those makes the steps small.
    fn follow(&mut self, region: &Region, live: Live, part: &Part) {
        let seen = self.sources.seen;
        let routed = live.stamp != seen && region.routes.iter().any(|r| live.moved_since(r, seen));
        let tune = if part.glide { part.tune } else { self.tuned };
        let gains = part.gains();
        let stepped = routed || self.tuned != tune || self.gains != gains;
        let gliding = !self.sources.settled;
        if !stepped && !gliding && !region.moves_itself() {
            self.sources.seen = live.stamp;
            return;
        }
        self.look_ahead(region);
        if routed || gliding {
            self.sources.read(&region.routes, live, None);
        }
        self.sources.seen = live.stamp;
        (self.tuned, self.gains) = (tune, gains);
        let sums = self.sources.with_moving(&region.routes, live);
        let frames = if !self.sources.settled {
            CELL as u32
        } else if stepped {
            (STEP_SECS * self.rate).round().max(1.0) as u32
        } else {
            // An LFO alone does not cut a step's ramp short.
            self.ramp.max(CELL as u32)
        };
        for (i, state) in self.filters.iter_mut().enumerate() {
            if let (Some(state), Some(filter)) = (state, &region.filters[i]) {
                let filter = filter_at(filter, i, self.key, self.velocity, &sums);
                state.aim(&filter, self.rate, frames as usize);
            }
        }
        if let Some(x) = &mut self.extra {
            x.lfo_rate = sums.lfo_rates();
            for (i, band) in region.eq.iter().enumerate() {
                if let (Some(state), Some(band)) = (&mut x.eq[i], band) {
                    state.aim(&moved_band(band, sums.eq(i)), self.rate, frames as usize);
                }
            }
        }
        // An LFO on the filter alone moves nothing else.
        let placed = sums.place();
        if stepped || placed != self.placed {
            self.placed = placed;
            let max = region.amp.max_gain;
            let gain = summed_gain(self.gain_db, self.loudness_factor, &sums, max);
            let to = on_outputs(matrix(region, self.stereo, gain, &sums), self.gains);
            if to.iter().all(|m| m.is_finite()) {
                self.matrix_to = to;
            }
            self.ratio_to = pitched(self.base_ratio, sums.get(Target::Pitch) + self.tuned);
        }
        for i in 0..4 {
            self.matrix_step[i] = (self.matrix_to[i] - self.matrix[i]) / frames as f32;
        }
        self.ratio_step = (self.ratio_to - self.ratio) / f64::from(frames);
        self.ramp = frames;
        if region.eg.dynamic && !self.own_eg && (routed || gliding) {
            let mut params = envelope_params(&region.eg, self.velocity, &sums.eg()).0;
            self.release_secs = params.release_secs;
            params.attack_secs *= part.attack;
            params.release_secs *= part.release;
            // Elsewise the time run would be another share of the stage.
            self.env.retime(&self.params, &params);
            self.params = params;
        }
    }

    /// Adds the voice into `left` and `right`, as long as they or it lasts.
    pub fn render(
        &mut self,
        region: &Region,
        (live, part): (Live, &Part),
        data: &SoundData,
        tables: &SincBank,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let frames = left.len().min(right.len());
        if let Some(off) = &mut self.off {
            off.age = off.age.saturating_add(frames as u32);
        }
        let stereo = data.channels() == 2;
        let (mut source_l, mut source_r) = ([0.0f32; BUFFER], [0.0f32; BUFFER]);
        let mut at = 0;
        while at < frames && !self.done {
            if self.wait > 0 {
                let n = (frames - at).min(self.wait as usize);
                self.wait -= n as u32;
                at += n;
                continue;
            }
            self.expressions.begin_playing();
            let tune = f64::from(self.expressions.tune_ratio());
            if self.silent > 0 {
                let ratio = bounded(self.ratio * tune);
                let n = (frames - at).min(self.silent as usize);
                // Frame by frame, so the position does not depend on the cut.
                (0..n).for_each(|_| self.head.position += ratio);
                let cells = |silent: u32| silent as usize / CELL;
                let before = cells(self.silent);
                self.silent -= n as u32;
                if let Some(x) = &mut self.extra {
                    for eg in x.egs.iter_mut().flatten() {
                        for _ in cells(self.silent)..before {
                            eg.advance(CELL as f32 / self.rate);
                        }
                    }
                }
                at += n;
                continue;
            }
            if self.phase == 0 {
                let released = self.released();
                self.playback.wrap(&mut self.head, released);
                self.follow(region, live, part);
                self.cell_ratio = if self.ramp > 0 {
                    self.ratio.max(self.ratio_to)
                } else {
                    self.ratio
                };
                self.env_before = self.env;
                let target = self.env.advance(CELL as f32 / self.rate, &self.params);
                self.step = (target - self.level) / CELL as f32;
            }
            let mut ratio = bounded(self.ratio * tune);
            // The fastest the playhead gets in these frames.
            let fastest = if self.ramp > 0 {
                ratio.max(bounded(self.ratio_to * tune))
            } else {
                ratio
            };
            let fits = ((BUFFER - TAPS - 2) as f64 / fastest) as usize + 1;
            let n = (frames - at).min(CELL - self.phase).min(fits);
            let span = ((n - 1) as f64 * fastest) as usize + TAPS + 2;
            let span_r = if stereo { span } else { 0 };
            self.playback.fill(
                data,
                &self.head,
                BEFORE,
                &mut source_l[..span],
                &mut source_r[..span_r],
            );
            // By the cell's ratio, so that a cut block picks the same kernel.
            let table = tables.pick((1.0 / bounded(self.cell_ratio * tune)) as f32);
            // The full-band kernel on a whole frame gives that frame.
            let full_band = bounded(self.cell_ratio * tune) <= 1.0;
            let base = self.head.position.floor();
            let mut played = 0;
            while played < n && !self.done {
                self.run_out();
                if self.done {
                    break;
                }
                let whole = self.head.position.floor();
                let k = (whole - base) as usize;
                let between = self.head.position - whole;
                let (mut l, mut r) = if full_band && between == 0.0 {
                    let l = source_l[k + BEFORE];
                    (l, if stereo { source_r[k + BEFORE] } else { l })
                } else {
                    let (a, b, t) = table.weights(between);
                    let weights = std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
                    let l = convolve(&source_l[k..k + TAPS], &weights);
                    let r = if stereo {
                        convolve(&source_r[k..k + TAPS], &weights)
                    } else {
                        l
                    };
                    (l, r)
                };
                for filter in self.filters.iter_mut().flatten() {
                    (l, r) = filter.process(l, r, stereo);
                }
                if let Some(x) = &mut self.extra {
                    for band in x.eq.iter_mut().flatten() {
                        (l, r) = band.process(l, r, stereo);
                    }
                }
                if !self.expressions.brightness_is_neutral() {
                    self.expressions.next_brightness();
                    if self.expressions.brightness_is_neutral() {
                        self.tilt.reset();
                    } else {
                        (l, r) = self.tilt.process(l, r, self.expressions.tilt_gain());
                    }
                }
                if self.ramp > 0 {
                    self.ramp -= 1;
                    if self.ramp == 0 {
                        (self.matrix, self.ratio) = (self.matrix_to, self.ratio_to);
                        self.filters
                            .iter_mut()
                            .flatten()
                            .for_each(VoiceFilter::land);
                        if let Some(x) = &mut self.extra {
                            x.eq.iter_mut().flatten().for_each(VoiceFilter::land);
                        }
                    } else {
                        for (m, step) in self.matrix.iter_mut().zip(self.matrix_step) {
                            *m += step;
                        }
                        self.ratio += self.ratio_step;
                    }
                    ratio = bounded(self.ratio * tune);
                }
                self.level += self.step;
                let mut gain = self.level * self.fade;
                if self.fade_left > 0 {
                    self.fade_curve = self.fade_curve * self.fade_rate + self.fade_step;
                    self.fade = self.fade_from * (1.0 - self.fade_curve).max(0.0) as f32;
                    self.fade_left -= 1;
                    self.done = self.fade_left == 0;
                }
                let [ll, lr, rl, rr] = self.matrix;
                let (mut out_l, mut out_r) = (ll * l + lr * r, rl * l + rr * r);
                if !self.expressions.gains_are_unity() {
                    let (x, y) = self.expressions.next_gains();
                    (out_l, out_r) = (out_l * x, out_r * y);
                }
                gain = gain.max(0.0);
                left[at + played] += out_l * gain;
                right[at + played] += out_r * gain;
                self.head.position += ratio;
                played += 1;
                self.sounded = true;
            }
            at += played;
            self.phase = (self.phase + played) % CELL;
            if self.phase == 0 && played > 0 {
                self.advance_lfos(region, CELL);
            }
            self.run_out();
            if self.phase == 0 && self.env.is_idle() {
                self.done = true;
            }
        }
    }

    /// Once the playhead has run off the sound: its last frame holds while the
    /// voice fades, as sfizz does, so that it is not cut dead. A voice not yet
    /// heard ends at once.
    fn run_out(&mut self) {
        if self.playback.ended(&self.head) {
            if self.sounded {
                self.fade_over(OFF_SECS, SFZ_OFF_SHAPE);
            } else {
                self.done = true;
            }
        }
    }
}
