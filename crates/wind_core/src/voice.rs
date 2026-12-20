//! One wind note. It starts on the take that supplies most of the mix at the dynamic and plays its recorded attack
//! alone, level and tilt following the dynamic; once it has passed the root's settling frame
//! the other take joins at the same file position over `JOIN_SECS`, and from then on the two
//! are crossfaded linearly in amplitude (their overtones are in phase, so the mix is one
//! smooth change of every overtone) by the dynamic. The slow quantities (weights, tilt, pitch)
//! are worked out on the 32-frame grid and interpolated between its lines.

use crate::life::Drift;
use decibel::db_to_gain_f64;
use note_expression::{Kind, NoteExpressions, Tilt};
use piano_core::grid::GRID;
use piano_core::{morph, SoundSet};
use resampling::{cubic_interpolate_at, PlaybackSource};

/// The dynamic follows its target with this time constant.
const DYNAMIC_SECS: f64 = 0.02;
/// The second take comes in over this long.
const JOIN_SECS: f64 = 0.1;
/// A released note falls over this long; a stolen or struck-again one over `resampling`'s steal fade.
pub(crate) const FALL_SECS: f64 = 0.08;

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
    rate: f64,
    neutral: NoteExpressions,
    tilt: Tilt,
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
            rate,
            neutral: NoteExpressions::new(rate as f32),
            tilt: Tilt::new(rate as f32),
        }
    }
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
}

/// What `Voice::start` needs.
pub(crate) struct Start {
    pub key: u8,
    pub age: u64,
    pub root: usize,
    /// File frames per output frame at the recorded pitch.
    pub step: f64,
    pub strikes: u32,
    pub velocity: f32,
    pub now: u64,
}

#[derive(Clone)]
pub(crate) struct Voice {
    pub active: bool,
    /// Faded out for a newer note: no longer counts against the polyphony.
    pub stolen: bool,
    pub key: u8,
    pub age: u64,
    amp: f32,
    root: usize,
    /// The take that plays the attack.
    take: usize,
    pos: f64,
    step: f64,
    born: u64,
    strike: f32,
    pressure: f32,
    dynamic: f32,
    /// How far the second take has come in, 0..1; above 0 once the settling frame has passed.
    join: f32,
    from: Cell,
    to: Cell,
    drift: Drift,
    expressions: NoteExpressions,
    tilt: Tilt,
    fade: f32,
    fade_step: f32,
}

impl Voice {
    pub(crate) fn idle() -> Self {
        Self {
            active: false,
            stolen: false,
            key: 0,
            age: 0,
            amp: 0.0,
            root: 0,
            take: 0,
            pos: 0.0,
            step: 0.0,
            born: 0,
            strike: 0.0,
            pressure: 0.0,
            dynamic: 0.0,
            join: 0.0,
            from: Cell::default(),
            to: Cell::default(),
            drift: Drift::new(0, 0),
            expressions: NoteExpressions::default(),
            tilt: Tilt::new(48_000.0),
            fade: 1.0,
            fade_step: 0.0,
        }
    }

    pub(crate) fn start(&mut self, s: Start, set: &SoundSet, law: &Law, breath: f32, bend: f64) {
        let strike = s.velocity / 127.0;
        let dynamic = dynamic(strike, breath);
        let x = morph::position(&law.centres, f64::from(dynamic) * 127.0, 0.0);
        // The take that supplies at least half the amplitude of the mix plays the attack.
        let (_, share) = law.blend(s.root, x);
        let amp = law.levels[s.root].amp;
        *self = Self {
            active: true,
            key: s.key,
            age: s.age,
            root: s.root,
            take: usize::from(share[1] * amp[1] >= share[0] * amp[0]),
            pos: f64::from(set.pre_roll_frames),
            step: s.step,
            born: s.now,
            strike,
            dynamic,
            drift: Drift::new(s.key, s.strikes),
            expressions: law.neutral,
            tilt: law.tilt,
            ..Self::idle()
        };
        self.aim(set, law, breath, bend, s.now);
        self.from = self.to;
    }

    pub(crate) fn counted(&self) -> bool {
        self.active && !self.stolen
    }

    /// Letting go, or on its way out.
    pub(crate) fn releasing(&self) -> bool {
        self.fade_step != 0.0
    }

    pub(crate) fn counts_on(&self, key: u8) -> bool {
        self.counted() && self.key == key
    }

    /// How loud it sounds now, for choosing what to steal.
    pub(crate) fn level(&self) -> f32 {
        self.amp * self.fade
    }

    /// Falls out over the steps `step` makes (never slower than a fall already running).
    pub(crate) fn fade_out(&mut self, step: f32) {
        self.fade_step = self.fade_step.max(step);
    }

    pub(crate) fn steal(&mut self, step: f32) {
        self.fade_out(step);
        self.stolen = true;
    }

    /// A note's own pressure is its breath; the rest are the shared expressions.
    pub(crate) fn express(&mut self, kind: Kind, value: f64) {
        match kind {
            Kind::Pressure if value.is_finite() => self.pressure = value.clamp(0.0, 1.0) as f32,
            Kind::Pressure => {}
            _ => self.expressions.set(kind, value),
        }
    }

    /// The grid line at frame `now`: the dynamic moves one cell towards its target and the
    /// weights, tilt and pitch are worked out for the cell that starts here.
    pub(crate) fn aim(&mut self, set: &SoundSet, law: &Law, breath: f32, bend: f64, now: u64) {
        let target = dynamic(self.strike, breath.max(self.pressure));
        self.dynamic += (target - self.dynamic) * law.smooth;
        let root = &set.roots[self.root];
        if self.join > 0.0 || self.pos >= root.settled.unwrap_or(0) as f64 {
            self.join = (self.join + law.join_step).min(1.0);
        }
        let x = morph::position(&law.centres, f64::from(self.dynamic) * 127.0, 0.0);
        let (a, mixed) = law.blend(self.root, x);
        let tilt_db = morph::tilt_db(x, self.take, &root.gaps);
        let alone = a / law.levels[self.root].amp[self.take]
            * f64::from(root.samples[self.take].level_keep(tilt_db));
        let (cents, db) = self.drift.at(now - self.born, law.rate);
        let (j, drift_gain) = (f64::from(self.join), db_to_gain_f64(db));
        let w = std::array::from_fn(|i| {
            let own = if i == self.take { alone } else { 0.0 };
            let gain = f64::from(root.samples[i].gain) * drift_gain;
            (gain * ((1.0 - j) * own + j * mixed[i])) as f32
        });
        self.from = self.to;
        self.to = Cell {
            w,
            tilt: ((1.0 - j) * (db_to_gain_f64(tilt_db) - 1.0)) as f32,
            ratio: bend * (cents / 1200.0).exp2(),
        };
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
        let tune = f64::from(self.expressions.tune_ratio());
        self.expressions.begin_playing();
        for i in 0..left.len() {
            if self.fade_step != 0.0 {
                self.fade -= self.fade_step;
                if self.fade <= 0.0 {
                    self.active = false;
                    return;
                }
            }
            let floor = self.pos.floor() as i64;
            if floor > len {
                self.active = false;
                return;
            }
            let k = ((now + i as u64) % GRID) as f32 / GRID as f32;
            let lerp = |a: f32, b: f32| a + (b - a) * k;
            let t = (self.pos - floor as f64) as f32;
            let (mut l, mut r) = (0.0, 0.0);
            for take in (0..2).filter(|&t| used[t]) {
                let w = lerp(self.from.w[take], self.to.w[take]);
                let a = cubic_interpolate_at(&src[take][0], floor, t, None);
                let b = if mono {
                    a
                } else {
                    cubic_interpolate_at(&src[take][1], floor, t, None)
                };
                l += w * a;
                r += w * b;
            }
            let bright = if self.expressions.brightness_is_neutral() {
                1.0
            } else {
                self.expressions.next_brightness();
                self.expressions.tilt_gain()
            };
            let gain = (1.0 + lerp(self.from.tilt, self.to.tilt)) * bright;
            if gain != 1.0 {
                (l, r) = self.tilt.process(l, r, gain);
            } else {
                self.tilt.reset();
            }
            let (gl, gr) = if self.expressions.gains_are_unity() {
                (1.0, 1.0)
            } else {
                self.expressions.next_gains()
            };
            left[i] += l * gl * self.fade;
            right[i] += r * gr * self.fade;
            let ratio = self.from.ratio + (self.to.ratio - self.from.ratio) * f64::from(k);
            self.pos += self.step * tune * ratio;
            // Kept inside the loop, one frame past its end: the cubic's four taps then read the
            // wrap through the source, which the load-time cross-fade made continuous.
            if let Some((start, end)) = lap.filter(|&(_, end)| self.pos >= end + 1.0) {
                self.pos -= end - start;
            }
        }
    }
}
