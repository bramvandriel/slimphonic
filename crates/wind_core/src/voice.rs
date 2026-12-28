//! One wind note. It starts on the take that supplies most of the mix at the dynamic and plays its recorded attack
//! alone, level and tilt following the dynamic; once it has passed the root's settling frame
//! the other take joins at the same file position over `JOIN_SECS`, and from then on the two
//! are crossfaded linearly in amplitude (their overtones are in phase, so the mix is one
//! smooth change of every overtone) by the dynamic. The slow quantities (weights, tilt, pitch)
//! are worked out on the 32-frame grid and interpolated between its lines.

use crate::life::{Drift, Vibrato};
use crate::transition::Transition;
use decibel::db_to_gain_f64;
use note_expression::{Kind, NoteExpressions, Tilt};
use piano_core::grid::GRID;
use piano_core::{position, tilt_db, SoundSet};
use resampling::{cubic_interpolate_at, GrainReader, PlaybackSource};

/// The dynamic follows its target with this time constant.
const DYNAMIC_SECS: f64 = 0.02;
/// The second take comes in over this long.
const JOIN_SECS: f64 = 0.1;
/// All notes off ends a note over this long; a stolen or struck-again one over `resampling`'s
/// steal fade.
const FALL_SECS: f64 = 0.08;
/// A key let go falls exponentially with this time constant (-20 dB after 138 ms) ...
const RELEASE_SECS: f64 = 0.06;
/// ... and is off this far down (-60 dB).
const RELEASE_FLOOR: f32 = 0.001;
/// A slur cross-fades the two notes over this long.
const SLUR_SECS: f64 = 0.04;
/// A glide is a short, hidden lip slur, never a portamento.
pub const MAX_GLIDE_SECS: f64 = 0.06;
/// Bloom at 1 starts a note this many dB darker above 2 kHz, at its own level, and it has opened
/// this long after its start (tuned by ear, the owner's to change).
const BLOOM_DB: f64 = 12.0;
const BLOOM_SECS: f64 = 0.15;
/// What the vibrato reaches at full depth and full breath: cents, dB and tilt gain.
const VIBRATO_CENTS: f64 = 25.0;
const VIBRATO_DB: f64 = 1.0;
const VIBRATO_TILT: f64 = 0.15;
/// A slur's phase search: the stretch compared (`PTS` points `PTS_STRIDE` frames apart), the
/// coarse step in frames and the share of a period looked through.
const PTS: usize = 96;
const PTS_STRIDE: f64 = 3.0;
const COARSE_STEP: f64 = 4.0;
const PERIOD_MARGIN: f64 = 1.1;

/// What the set and the sample rate fix for every voice.
pub(crate) struct Law {
    centres: [u8; 2],
    /// Per root, its two takes' levels.
    levels: Box<[Level]>,
    /// The share of the way to the target one grid cell takes.
    pub(crate) smooth: f32,
    join_step: f32,
    pub(crate) fall_step: f32,
    pub(crate) steal_step: f32,
    /// A let go note's gain is multiplied by this each frame.
    pub(crate) release_mul: f32,
    rate: f64,
    neutral: NoteExpressions,
    tilt: Tilt,
    /// A slur's cross-fade, per frame.
    pub(crate) slur_step: f32,
    /// The glide of a slur in grid cells (0: the pitch moves at once).
    pub(crate) glide_cells: u32,
    /// The vibrato knob (0..1) and its rate in Hz.
    pub(crate) vibrato: f64,
    pub(crate) vibrato_hz: f64,
    /// The Bloom knob (0..1).
    pub(crate) bloom: f64,
}

/// What a key keeps of its own while held, so a return to it loses nothing.
#[derive(Clone, Copy)]
pub(crate) struct Own {
    pub velocity: f32,
    pressure: f32,
    expressions: NoteExpressions,
}

impl Own {
    /// A note's own pressure is its breath; the rest are the shared expressions.
    pub(crate) fn express(&mut self, kind: Kind, value: f64) {
        match kind {
            Kind::Pressure if value.is_finite() => self.pressure = value.clamp(0.0, 1.0) as f32,
            Kind::Pressure => {}
            _ => self.expressions.set(kind, value),
        }
    }
}

/// What a root's two takes sound like as played: the rms of the loop times the make-up gain.
#[derive(Clone, Copy)]
struct Level {
    db: [f64; 2],
    amp: [f64; 2],
}

impl Level {
    fn of(root: &piano_core::SetRoot) -> Self {
        let amp = [0, 1].map(|i| {
            let s = &root.samples[i];
            let (from, to) = s
                .loop_points
                .map_or((0, s.audio.frames), |l| (l.start as usize, l.end as usize));
            let ch = s.audio.channels;
            let span = &s.audio.samples[from * ch..to * ch];
            let sum: f64 = span.iter().map(|&v| f64::from(v).powi(2)).sum();
            (sum / span.len().max(1) as f64).sqrt() / 32768.0 * f64::from(s.gain)
        });
        Self {
            db: amp.map(decibel::gain_to_db_f64),
            amp,
        }
    }
}

impl Law {
    /// The level a note of `root` plays at, layer coordinate `x`: dB linear in `x` through the
    /// two takes' levels at their centres and on by gain beyond them. Returns it as an
    /// amplitude, and the weights of the two takes (in phase, so the amplitudes add) that give
    /// it: the louder take's share, and the gain over what the pair then makes.
    fn blend(&self, root: usize, x: f64) -> (f64, [f64; 2]) {
        let Level { db, amp } = self.levels[root];
        let a = db_to_gain_f64(db[0] + (db[1] - db[0]) * x);
        let span = amp[1] - amp[0];
        let share = ((a - amp[0]) / span.max(1e-9)).clamp(0.0, 1.0);
        let over = a / (amp[0] + share * span);
        (a, [over * (1.0 - share), over * share])
    }

    pub(crate) fn new(set: &SoundSet, rate: f64) -> Self {
        let cell = GRID as f64;
        Self {
            centres: [set.layers[0].velocity_centre, set.layers[1].velocity_centre],
            levels: set.roots.iter().map(Level::of).collect(),
            smooth: smoothing::one_pole_gain_secs(DYNAMIC_SECS / cell, rate) as f32,
            join_step: (cell / (JOIN_SECS * rate)) as f32,
            fall_step: (1.0 / (FALL_SECS * rate)) as f32,
            steal_step: (1.0 / (f64::from(resampling::STEAL_FADE_SECS) * rate)) as f32,
            release_mul: (-1.0 / (RELEASE_SECS * rate)).exp() as f32,
            rate,
            neutral: NoteExpressions::new(rate as f32),
            tilt: Tilt::new(rate as f32),
            slur_step: (1.0 / (SLUR_SECS * rate)) as f32,
            glide_cells: 0,
            vibrato: 0.0,
            vibrato_hz: 5.5,
            bloom: 0.0,
        }
    }

    /// Output frames in one period of the pitch of key `key` (fractional: a key and a glide's
    /// offset), a few percent over for a root recorded off its nominal pitch.
    pub(crate) fn period_frames(&self, key: f64) -> f64 {
        PERIOD_MARGIN * self.rate / (440.0 * ((key - 69.0) / 12.0).exp2())
    }

    /// Frames in `ms` milliseconds.
    pub(crate) fn frames(&self, ms: f64) -> u64 {
        (ms * 1e-3 * self.rate).round() as u64
    }

    /// The glide in frames.
    pub(crate) fn glide_cells_frames(&self) -> u64 {
        u64::from(self.glide_cells) * GRID
    }

    pub(crate) fn set_glide_secs(&mut self, secs: f64) {
        self.glide_cells =
            (secs.clamp(0.0, MAX_GLIDE_SECS) * self.rate / GRID as f64).round() as u32;
    }

    /// A fresh note's own state at `velocity`.
    pub(crate) fn own(&self, velocity: f32) -> Own {
        Own {
            velocity,
            pressure: 0.0,
            expressions: self.neutral,
        }
    }
}

/// The gain of an equal-power fade at `x`: the square root, its last sixteenth a straight line,
/// since the root's step where a fade starts or ends ticks.
pub(crate) fn equal_power(x: f32) -> f32 {
    x.sqrt().min(4.0 * x)
}

fn read_at<S: PlaybackSource>(src: &S, pos: f64) -> f32 {
    let floor = pos.floor();
    cubic_interpolate_at(src, floor as i64, (pos - floor) as f32, None)
}

/// The strike sets the note, breath pushes it up from there; both 0..1.
pub(crate) fn dynamic(strike: f32, breath: f32) -> f32 {
    strike + breath * (1.0 - strike)
}

/// What a voice's slow quantities are at one grid line.
#[derive(Clone, Copy, Default)]
struct Cell {
    /// Each take's amplitude, its own make-up gain included.
    w: [f32; 2],
    /// The tilt's high-frequency gain minus 1.
    tilt: f32,
    /// The factor on the playback step: bend and drift.
    ratio: f64,
    /// The slide's and the transition's share of `ratio`: what grains move instead of the
    /// reading speed.
    rs: f64,
}

/// What `Voice::start` needs.
pub(crate) struct Start {
    pub key: u8,
    pub age: u64,
    pub root: usize,
    /// File frames per output frame at the recorded pitch.
    pub step: f64,
    pub strikes: u32,
    pub own: Own,
    pub now: u64,
    pub slur: Option<Slur>,
    /// Which player of a section this is (0 the first, or the only one), its left and right gains,
    /// its entry in frames after `now` when struck, and the first one's root: the level it plays at.
    pub player: usize,
    pub gains: [f32; 2],
    pub delay: u64,
    pub like: usize,
}

/// How a slurred note enters: in its steady part (both takes joined, in phase), rising over the
/// slur's cross-fade, on the pitch the line has reached and gliding on with it.
#[derive(Clone, Copy)]
pub(crate) struct Slur {
    /// The loop position that sounds in phase with the note it replaces.
    pub pos: f64,
    pub slide: Slide,
    pub transition: Transition,
    pub power: bool,
}

/// A pitch offset in semitones that moves by `rate` per grid cell for `cells` cells: one line
/// shared by the note that goes and the note that comes.
#[derive(Clone, Copy, Default)]
pub(crate) struct Slide {
    pub semitones: f64,
    pub rate: f64,
    pub cells: u32,
}

#[derive(Clone)]
pub(crate) struct Voice {
    pub active: bool,
    /// Faded out for a newer note: no longer counts against the polyphony.
    pub stolen: bool,
    pub key: u8,
    /// The players of one note share it.
    pub age: u64,
    pub player: usize,
    gains: [f32; 2],
    amp: f32,
    root: usize,
    /// The take that plays the attack.
    take: usize,
    pos: f64,
    step: f64,
    /// The frame it enters on: a section's added player waits for it, silent.
    born: u64,
    /// The Bloom it was struck with; none in a slur, which has no attack.
    bloom: f64,
    strike: f32,
    own: Own,
    dynamic: f32,
    /// How far the second take has come in, 0..1; above 0 once the settling frame has passed.
    join: f32,
    from: Cell,
    to: Cell,
    drift: Drift,
    vibrato: Vibrato,
    tilt: Tilt,
    fade: f32,
    fade_step: f32,
    /// The release, 1 until the key is let go; it multiplies with a fade.
    decay: f32,
    decay_mul: f32,
    /// A slurred note rises from 0 to 1 over the cross-fade.
    rise: f32,
    rise_step: f32,
    slide: Slide,
    /// Set while a slide moves the pitch of a glided voice.
    grains: Option<GrainReader>,
    /// The cross-fade this voice is in runs on equal power, not equal amplitude.
    pub(crate) power: bool,
    /// What sounds over the slur this note is part of.
    transition: Transition,
}

impl Voice {
    pub(crate) fn idle() -> Self {
        Self {
            active: false,
            stolen: false,
            key: 0,
            age: 0,
            player: 0,
            gains: [1.0; 2],
            amp: 0.0,
            root: 0,
            take: 0,
            pos: 0.0,
            step: 0.0,
            born: 0,
            bloom: 0.0,
            strike: 0.0,
            own: Own {
                velocity: 0.0,
                pressure: 0.0,
                expressions: NoteExpressions::default(),
            },
            dynamic: 0.0,
            join: 0.0,
            from: Cell::default(),
            to: Cell::default(),
            drift: Drift::new(0, 0),
            vibrato: Vibrato::new(0, 0),
            tilt: Tilt::new(48_000.0),
            fade: 1.0,
            fade_step: 0.0,
            decay: 1.0,
            decay_mul: 1.0,
            rise: 1.0,
            rise_step: 0.0,
            slide: Slide::default(),
            grains: None,
            power: false,
            transition: Transition::default(),
        }
    }

    pub(crate) fn start(&mut self, s: Start, set: &SoundSet, law: &Law, breath: f32, bend: f64) {
        let strike = s.own.velocity / 127.0;
        let dynamic = dynamic(strike, breath);
        let x = position(&law.centres, f64::from(dynamic) * 127.0, 0.0);
        // The take that supplies at least half the amplitude of the mix plays the attack.
        let (own, share) = law.blend(s.root, x);
        let even = (law.blend(s.like, x).0 / own) as f32;
        let amp = law.levels[s.root].amp;
        *self = Self {
            active: true,
            key: s.key,
            age: s.age,
            player: s.player,
            gains: s.gains.map(|g| g * even),
            root: s.root,
            take: usize::from(share[1] * amp[1] >= share[0] * amp[0]),
            pos: s.slur.map_or(f64::from(set.pre_roll_frames), |s| s.pos),
            step: s.step,
            born: s.now + s.slur.map_or(s.delay, |_| 0),
            bloom: s.slur.map_or(law.bloom, |_| 0.0),
            power: s.slur.is_some_and(|s| s.power),
            strike,
            dynamic,
            join: f32::from(s.slur.is_some()),
            rise: if s.slur.is_some() { 0.0 } else { 1.0 },
            rise_step: law.slur_step,
            slide: s.slur.map_or_else(Slide::default, |s| s.slide),
            transition: s.slur.map_or_else(Transition::default, |s| s.transition),
            drift: Drift::new(s.key, s.strikes),
            vibrato: Vibrato::new(s.key, s.strikes),
            own: s.own,
            tilt: law.tilt,
            ..Self::idle()
        };
        if self.slide.cells > 0 {
            // The aim below is not a step of the line the old note is on.
            self.slide.cells += 1;
            self.slide.semitones -= self.slide.rate;
        }
        self.aim(set, law, breath, bend, s.now);
        self.from = self.to;
    }

    pub(crate) fn counted(&self) -> bool {
        self.active && !self.stolen
    }

    /// Letting go, or on its way out.
    pub(crate) fn releasing(&self) -> bool {
        self.fade_step != 0.0 || self.decay_mul != 1.0
    }

    pub(crate) fn counts_on(&self, key: u8) -> bool {
        self.counted() && self.key == key
    }

    /// How loud it sounds now, for choosing what to steal.
    pub(crate) fn level(&self) -> f32 {
        self.amp * self.fade * self.decay
    }

    /// The key was let go: the note decays by `mul` each frame.
    pub(crate) fn release(&mut self, mul: f32) {
        self.decay_mul = mul;
    }

    /// Falls out over the steps `step` makes (never slower than a fall already running).
    pub(crate) fn fade_out(&mut self, step: f32) {
        self.fade_step = self.fade_step.max(step);
    }

    pub(crate) fn steal(&mut self, step: f32) {
        self.fade_out(step);
        self.stolen = true;
    }

    pub(crate) fn express(&mut self, kind: Kind, value: f64) {
        self.own.express(kind, value);
    }

    /// Where the pitch line is, in key semitones from this note's own key.
    pub(crate) fn slide(&self) -> f64 {
        self.slide.semitones
    }

    /// The line the note follows from now on.
    pub(crate) fn set_slide(&mut self, slide: Slide) {
        // A jump takes effect now, not at the next grid line.
        let jump = ((slide.semitones - self.slide.semitones) / 12.0).exp2();
        self.from.ratio *= jump;
        self.to.ratio *= jump;
        self.from.rs *= jump;
        self.to.rs *= jump;
        self.slide = slide;
    }

    /// The transition of the slur this note is leaving.
    pub(crate) fn set_transition(&mut self, transition: Transition) {
        self.transition = transition;
    }

    /// The grid line at frame `now`: the dynamic moves one cell towards its target and the
    /// weights, tilt and pitch are worked out for the cell that starts here.
    pub(crate) fn aim(&mut self, set: &SoundSet, law: &Law, breath: f32, bend: f64, now: u64) {
        let breath = breath.max(self.own.pressure);
        let target = dynamic(self.strike, breath);
        self.dynamic += (target - self.dynamic) * law.smooth;
        if self.slide.cells > 0 {
            self.slide.cells -= 1;
            self.slide.semitones += self.slide.rate;
        }
        // Deeper with more breath, and gone until about 0.4 s in.
        let vib = law.vibrato * (0.5 + 0.5 * f64::from(breath));
        let elapsed = now.saturating_sub(self.born);
        let vib = vib * self.vibrato.step(elapsed, law.vibrato_hz, law.rate);
        let root = &set.roots[self.root];
        if self.join > 0.0 || self.pos >= root.settled.unwrap_or(0) as f64 {
            self.join = (self.join + law.join_step).min(1.0);
        }
        let x = position(&law.centres, f64::from(self.dynamic) * 127.0, 0.0);
        let (a, mixed) = law.blend(self.root, x);
        // Bloom opens the tilt of the take that attacks alone, by a figure of its own: in some
        // roots the measured gap between the takes is nothing, or the loud one is the darker.
        let t = (elapsed as f64 / (BLOOM_SECS * law.rate)).min(1.0);
        let shut = self.bloom * (1.0 - t * t * (3.0 - 2.0 * t));
        let tilt_db = tilt_db(x, self.take, &root.gaps) - BLOOM_DB * shut;
        let alone = a / law.levels[self.root].amp[self.take]
            * f64::from(root.samples[self.take].level_keep(tilt_db));
        let (cents, db) = self.drift.at(elapsed, law.rate);
        let (dip, lift, semis) = self.transition.at(now);
        let (cents, db) = (cents + VIBRATO_CENTS * vib, db + VIBRATO_DB * vib + dip);
        let (j, drift_gain) = (f64::from(self.join), db_to_gain_f64(db));
        let w = std::array::from_fn(|i| {
            let own = if i == self.take { alone } else { 0.0 };
            let gain = f64::from(root.samples[i].gain) * drift_gain;
            (gain * ((1.0 - j) * own + j * mixed[i])) as f32
        });
        let rs = ((self.slide.semitones + semis) / 12.0).exp2();
        self.from = self.to;
        self.to = Cell {
            w,
            tilt: ((1.0 - j) * (db_to_gain_f64(tilt_db) - 1.0) + VIBRATO_TILT * vib + lift) as f32,
            ratio: bend * (cents / 1200.0).exp2() * rs,
            rs,
        };
        // Only a glide is coloured: a jump (no glide, passing partials) stays as it was.
        if self.grains.is_none() && self.slide.cells > 0 {
            // The loop is whole periods of the root's exact pitch, so its grid is known.
            let key = f64::from(root.midi) + f64::from(root.cents) / 100.0;
            let period = f64::from(set.sample_rate) / (440.0 * ((key - 69.0) / 12.0).exp2());
            // Its marks sit on the strongest peak of a period.
            let src = root.samples[self.take].source(0);
            let at = |i: usize| self.pos + i as f64 * 0.5;
            let peak = (0..(2.0 * period) as usize).max_by(|&a, &b| {
                read_at(&src, at(a))
                    .abs()
                    .total_cmp(&read_at(&src, at(b)).abs())
            });
            self.grains = Some(GrainReader::new(period, self.pos, at(peak.unwrap_or(0))));
        }
        self.amp = w[0] + w[1];
    }

    /// Adds the next frames, `now` being the absolute frame of the first. A segment never
    /// crosses a grid line, so the weights are read between the two lines it lies in.
    pub(crate) fn render(&mut self, set: &SoundSet, now: u64, left: &mut [f32], right: &mut [f32]) {
        let root = &set.roots[self.root];
        let mono = set.channels == 1;
        let src = [0, 1].map(|t| {
            let s = &root.samples[t];
            [s.source(0), s.source(usize::from(!mono))]
        });
        let lap = root.samples[0]
            .loop_points
            .map(|l| (l.start as f64, l.end as f64));
        let len = src[0][0].len() as i64;
        let used = [0, 1].map(|t| self.from.w[t] != 0.0 || self.to.w[t] != 0.0);
        let tune = f64::from(self.own.expressions.tune_ratio());
        self.own.expressions.begin_playing();
        let [pl, pr] = self.gains;
        for i in 0..left.len() {
            if self.fade_step != 0.0 {
                self.fade -= self.fade_step;
                if self.fade <= 0.0 {
                    self.active = false;
                    return;
                }
            }
            self.decay *= self.decay_mul;
            if self.decay < RELEASE_FLOOR {
                self.active = false;
                return;
            }
            // A waiting player falls with its note all the same, so the players end together.
            if now + (i as u64) < self.born {
                continue;
            }
            if self.rise < 1.0 {
                self.rise = (self.rise + self.rise_step).min(1.0);
            }
            let floor = self.pos.floor() as i64;
            if floor > len {
                self.active = false;
                return;
            }
            let k = ((now + i as u64) % GRID) as f32 / GRID as f32;
            let lerp = |a: f32, b: f32| a + (b - a) * k;
            let rs = self.from.rs + (self.to.rs - self.from.rs) * f64::from(k);
            let (mut l, mut r) = (0.0, 0.0);
            let mut tap = |x: f64, window: f32| {
                let (floor, t) = (x.floor(), (x - x.floor()) as f32);
                for take in (0..2).filter(|&t| used[t]) {
                    let w = lerp(self.from.w[take], self.to.w[take]) * window;
                    let a = cubic_interpolate_at(&src[take][0], floor as i64, t, None);
                    let b = if mono {
                        a
                    } else {
                        cubic_interpolate_at(&src[take][1], floor as i64, t, None)
                    };
                    l += w * a;
                    r += w * b;
                }
            };
            match &self.grains {
                None => tap(self.pos, 1.0),
                Some(g) => {
                    g.for_each_tap(tap);
                    let norm = rs.powf(-0.5) as f32;
                    (l, r) = (l * norm, r * norm);
                }
            }
            let bright = if self.own.expressions.brightness_is_neutral() {
                1.0
            } else {
                self.own.expressions.next_brightness();
                self.own.expressions.tilt_gain()
            };
            let gain = (1.0 + lerp(self.from.tilt, self.to.tilt)) * bright;
            if gain != 1.0 {
                (l, r) = self.tilt.process(l, r, gain);
            } else {
                self.tilt.reset();
            }
            let (gl, gr) = if self.own.expressions.gains_are_unity() {
                (pl, pr)
            } else {
                let (gl, gr) = self.own.expressions.next_gains();
                (gl * pl, gr * pr)
            };
            let level = self.fade * self.rise;
            let level = if self.power {
                equal_power(level)
            } else {
                level
            };
            let level = level * self.decay;
            left[i] += l * gl * level;
            right[i] += r * gr * level;
            let ratio = self.from.ratio + (self.to.ratio - self.from.ratio) * f64::from(k);
            // Grains play the source at the unbent rate; the pitch is their spacing.
            let step = self.step * tune * ratio / if self.grains.is_some() { rs } else { 1.0 };
            if let Some(g) = &mut self.grains {
                g.advance(self.pos, step, rs, lap);
            }
            self.pos += step;
            // Kept inside the loop, one frame past its end: the cubic's four taps then read the
            // wrap through the source, which the load-time cross-fade made continuous.
            if let Some((start, end)) = lap.filter(|&(_, end)| self.pos >= end + 1.0) {
                self.pos -= end - start;
            }
        }
    }

    /// Where in `root`'s loop a note that plays `rate` file frames per output frame sounds in
    /// phase with this one as it plays on: the stretch this note is about to play against the
    /// stretch each position of one period would play (both at the same pitch), the best
    /// normalised correlation, coarse then fine.
    pub(crate) fn phase_match(&self, set: &SoundSet, to: (usize, f64, f64), now: u64) -> f64 {
        let (root, rate, period) = to;
        let old = set.roots[self.root].samples[self.take].source(0);
        let at = |semitones: f64| self.step * (semitones / 12.0).exp2();
        // This note reaches its new pitch over the next whole grid cell: match as if at once.
        let end = at(self.slide.semitones + self.slide.rate * f64::from(self.slide.cells));
        let lead = (GRID - now % GRID) % GRID + GRID / 2;
        let from = self.pos + (at(self.slide.semitones) - end) * lead as f64;
        let reference: [f32; PTS] =
            std::array::from_fn(|j| read_at(&old, from + j as f64 * PTS_STRIDE * end));
        Self::align(&reference, set, root, rate, period).0
    }

    /// [`Self::phase_match`] for a note that enters at frame `now` whose old note plays by grains:
    /// the match is against a render of a copy of this voice (no allocation) from `now` on.
    pub(crate) fn phase_match_rendered(
        &self,
        set: &SoundSet,
        law: &Law,
        (breath, bend): (f32, f64),
        now: u64,
        (root, rate, period): (usize, f64, f64),
    ) -> (f64, f32) {
        const SPAN: usize = PTS * PTS_STRIDE as usize;
        let (mut copy, mut l, mut r) = (self.clone(), [0.0; SPAN], [0.0; SPAN]);
        let mut at = 0;
        while at < SPAN {
            let t = now + at as u64;
            if t.is_multiple_of(GRID) {
                copy.aim(set, law, breath, bend, t);
            }
            let cut = ((piano_core::grid::next_line(t) - now) as usize).min(SPAN);
            copy.render(set, t, &mut l[at..cut], &mut r[at..cut]);
            at = cut;
        }
        let reference = std::array::from_fn(|j| l[j * PTS_STRIDE as usize]);
        Self::align(&reference, set, root, rate, period)
    }

    /// [`Self::phase_match`] against any stretch of output, `PTS` points `PTS_STRIDE` frames apart.
    pub(crate) fn align(
        reference: &[f32; PTS],
        set: &SoundSet,
        root: usize,
        rate: f64,
        period: f64,
    ) -> (f64, f32) {
        let take = &set.roots[root].samples[0];
        let new = take.source(0);
        let start = take.loop_points.map_or(0.0, |l| l.start as f64);
        let read = |frame: f64| read_at(&new, start + frame * rate);
        let score = |point: &dyn Fn(usize) -> f32| {
            let (mut dot, mut energy) = (0.0f32, 1e-9f32);
            for (j, r) in reference.iter().enumerate() {
                let v = point(j);
                dot += r * v;
                energy += v * v;
            }
            dot / energy.sqrt()
        };
        let direct = |k: f64| score(&|j| read(k + j as f64 * PTS_STRIDE));
        let best = |scored: &mut dyn Iterator<Item = (f64, f32)>| {
            scored
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map_or(0.0, |(k, _)| k)
        };
        // The coarse positions and their points are whole frames, shared from one position to
        // the next: each is read once, into a ring, so a low note's long period stays cheap.
        const STRIDE: usize = PTS_STRIDE as usize;
        const WINDOW: usize = (PTS - 1) * STRIDE + 1;
        const RING: usize = WINDOW.next_power_of_two();
        let (mut ring, mut filled) = ([0.0f32; RING], 0);
        let steps = (period / COARSE_STEP).ceil() as usize;
        let coarse = best(&mut (0..steps).map(|i| {
            let k = i * COARSE_STEP as usize;
            while filled < k + WINDOW {
                ring[filled % RING] = read(filled as f64);
                filled += 1;
            }
            (k as f64, score(&|j| ring[(k + j * STRIDE) % RING]))
        }));
        let fine = best(&mut (-3..=3).map(|d| {
            let k = (coarse + f64::from(d)).max(0.0);
            (k, direct(k))
        }));
        // The normalised correlation at the best place: how alike the two notes' waves are there.
        let norm = reference
            .iter()
            .map(|r| r * r)
            .sum::<f32>()
            .sqrt()
            .max(1e-9);
        (start + fine * rate, direct(fine) / norm)
    }
}
