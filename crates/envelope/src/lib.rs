//! The one amplitude envelope every bundled instrument plays (Sampler and
//! Drum Kit through `resampling`'s voices, the Triadic Synth directly): an
//! optional start delay, then AHDSR, and [`envelope_curve`], the per-stage
//! tension shape the host's envelope widgets draw too.

/// AHDSR settings with per-stage tension, and a start delay. Taken on
/// every [`Envelope::advance`], so an instrument may pass fixed-at-note-on
/// values (the Sampler) or live ones (the Triadic Synth).
#[derive(Clone, Copy, Debug)]
pub struct AdsrParams {
    /// Silence (or the level a retrigger starts from) for this long before
    /// the Attack: SFZ's `ampeg_delay`. `0.0`, the default, skips the
    /// stage entirely, bit for bit as an envelope without one.
    pub delay_secs: f32,
    pub attack_secs: f32,
    /// `-1.0..=1.0`: `0` linear, positive starts slow and finishes fast
    /// (concave), negative the reverse. See [`envelope_curve`].
    pub attack_tension: f32,
    /// A flat plateau at full level for this long before decay starts —
    /// `0.0` (the common case) passes through in under a sample.
    pub hold_secs: f32,
    pub decay_secs: f32,
    pub decay_tension: f32,
    /// Level held during the Sustain stage, `0.0..=1.0`.
    pub sustain_level: f32,
    pub release_secs: f32,
    pub release_tension: f32,
    /// How Decay and Release fall: in a straight line or exponentially
    /// (the Attack is linear either way).
    pub fall: Fall,
    /// How far an exponential fall goes, as `exp(-exp_depth)`: the level a
    /// Release reaches at its time and the lowest a Decay's Sustain is taken
    /// to be. 9.0 (-78 dB) is the default.
    pub exp_depth: f32,
    /// A Release before Sustain also follows the curve the held note would
    /// have taken (see [`Envelope`]); off, it falls from the level at that
    /// moment alone, as SFZ does.
    pub release_follows_held: bool,
    /// A Decay that ends at Sustain 0 ends the envelope, instead of holding
    /// silence until the note-off.
    pub end_at_zero_sustain: bool,
    /// An exponential or shaped Decay lasts [`MIN_EXP_STAGE_SECS`] at least,
    /// as a Release does. Off where the caller has put that floor on the whole
    /// fall, of which `decay_secs` is only the way to the Sustain, as in SFZ.
    pub floor_decay: bool,
}

/// How an envelope's Decay and Release fall.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fall {
    /// A straight line from start to end level, bent by the stage's
    /// tension.
    #[default]
    Linear,
    /// The level falls by the same number of dB every moment: a Decay
    /// lands on its Sustain exactly at the Decay time, a Release reaches
    /// [`EXP_FLOOR_DB`] at the Release time. The tension bends time the
    /// same way as in `Linear`. How acoustic sounds die away.
    Exponential,
    /// SFZ's shaped stages, as sfizz plays them: each stage's tension field
    /// is its shape `s` ([`shape_curve`]) instead. The attack rises along
    /// the curve, decay and release fall by it, and a Decay lands on its
    /// Sustain at the Decay time.
    Shaped,
}

/// The largest shape; past it `e^s` leaves `f32`.
const MAX_SHAPE: f32 = 80.0;

/// SFZ's `ampeg_*_shape` curve over `t` in `0..=1`: `(e^(s t) - 1) / (e^s - 1)`,
/// a line at 0, slow at first above it and fast at first below.
#[inline]
pub fn shape_curve(t: f32, shape: f32) -> f32 {
    let (t, s) = (t.clamp(0.0, 1.0), shape.clamp(-MAX_SHAPE, MAX_SHAPE));
    if s.is_nan() || s.abs() < 1e-3 {
        t
    } else {
        (s * t).exp_m1() / s.exp_m1()
    }
}

/// [`shape_curve`]'s inverse: the `t` at which it reaches `y`.
#[inline]
pub fn shape_curve_inverse(y: f32, shape: f32) -> f32 {
    let (y, s) = (y.clamp(0.0, 1.0), shape.clamp(-MAX_SHAPE, MAX_SHAPE));
    if s.is_nan() || s.abs() < 1e-3 {
        y
    } else {
        ((y * s.exp_m1()).ln_1p() / s).clamp(0.0, 1.0)
    }
}

/// The default [`AdsrParams::exp_depth`], about -78 dB.
const EXP_DEPTH: f32 = 9.0;
/// [`EXP_DEPTH`] in dB.
pub const EXP_FLOOR_DB: f32 = -78.2;

/// [`envelope_curve`]'s inverse: the `t` at which it reaches `y`.
#[inline]
pub fn envelope_curve_inverse(y: f32, tension: f32) -> f32 {
    let y = y.clamp(0.0, 1.0);
    let tension = tension.clamp(-MAX_TENSION, MAX_TENSION);
    let exponent = 2f32.powf(tension.abs() * 3.0);
    if tension >= 0.0 {
        y.powf(1.0 / exponent)
    } else {
        1.0 - (1.0 - y).powf(1.0 / exponent)
    }
}

/// How long the Decay takes to reach the sustain, in seconds: its time,
/// whichever way it falls.
pub fn decay_stage_secs(p: &AdsrParams) -> f32 {
    if p.floor_decay {
        falling_stage_secs(p.decay_secs, p.fall)
    } else {
        min_stage_secs(p.decay_secs)
    }
}

/// The Decay's level `u` of its time (`p.decay_secs`) in, `u` in `0..=1`.
/// Exponentially it is dB-linear from full level to the sustain (a sustain
/// under the `exp_depth` floor counts as the floor).
#[inline]
pub fn decay_level(u: f32, p: &AdsrParams) -> f32 {
    decay_level_with(u, p, curve_exponent(p.decay_tension))
}

#[inline]
fn decay_level_with(u: f32, p: &AdsrParams, exponent: f32) -> f32 {
    let sustain = p.sustain_level.clamp(0.0, 1.0);
    let shaped = curve(u, p.decay_tension, exponent);
    match p.fall {
        Fall::Shaped => {
            let s = p.decay_tension;
            1.0 - shape_curve(u * shape_curve_inverse(1.0 - sustain, s), s)
        }
        Fall::Linear => 1.0 - shaped * (1.0 - sustain),
        Fall::Exponential => {
            if sustain <= 0.0 {
                (-p.exp_depth * shaped).exp()
            } else {
                (sustain.max((-p.exp_depth).exp()).ln() * shaped).exp()
            }
        }
    }
}

/// The time an SFZ `ampeg_decay` of `decay` seconds (time to the -78 dB
/// floor, as sfizz plays it) takes to reach `sustain` (0..=1): the Decay
/// time that gives a kit the same timing under [`Fall::Exponential`].
pub fn sfz_decay_to_stage_secs(decay: f32, sustain: f32, tension: f32) -> f32 {
    let sustain = sustain.clamp(0.0, 1.0);
    if sustain <= 0.0 {
        return decay;
    }
    let depth = (-sustain.ln() / EXP_DEPTH).min(1.0);
    decay * envelope_curve_inverse(depth, tension)
}

/// The inverse of [`sfz_decay_to_stage_secs`]: the SFZ `ampeg_decay` whose time to `sustain`
/// is `stage_secs`.
pub fn stage_secs_to_sfz_decay(stage_secs: f32, sustain: f32, tension: f32) -> f32 {
    let sustain = sustain.clamp(0.0, 1.0);
    if sustain <= 0.0 {
        return stage_secs;
    }
    let depth = (-sustain.ln() / EXP_DEPTH).min(1.0);
    match envelope_curve_inverse(depth, tension) {
        share if share > 0.0 => stage_secs / share,
        _ => stage_secs,
    }
}

/// What the Release has left of its starting level `u` of its time in,
/// `u` in `0..=1`; it ends at `u == 1` either way.
#[inline]
pub fn release_factor(u: f32, p: &AdsrParams) -> f32 {
    release_factor_with(u, p, curve_exponent(p.release_tension))
}

#[inline]
fn release_factor_with(u: f32, p: &AdsrParams, exponent: f32) -> f32 {
    let shaped = curve(u, p.release_tension, exponent);
    match p.fall {
        Fall::Linear => 1.0 - shaped,
        Fall::Exponential => (-p.exp_depth * shaped).exp(),
        Fall::Shaped => 1.0 - shape_curve(u, p.release_tension),
    }
}

impl AdsrParams {
    /// [`Default`], for a constant to fill in from.
    pub const DEFAULT: AdsrParams = AdsrParams {
        delay_secs: 0.0,
        fall: Fall::Linear,
        attack_secs: 0.005,
        attack_tension: 0.0,
        hold_secs: 0.0,
        decay_secs: 0.05,
        decay_tension: 0.0,
        sustain_level: 1.0,
        release_secs: 0.05,
        release_tension: 0.0,
        exp_depth: EXP_DEPTH,
        release_follows_held: true,
        end_at_zero_sustain: false,
        floor_decay: true,
    };
}

impl Default for AdsrParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The widest tension [`envelope_curve`] takes: the widgets offer
/// -1..=1, an imported envelope (an SFZ shape up to about ±21) more.
pub const MAX_TENSION: f32 = 1.5;

/// Bends a linear ramp `t` into a power curve via `tension` (clamped to
/// ±[`MAX_TENSION`]; the widgets' range is -1..=1): 0 is linear, positive starts slow and finishes fast,
/// negative the reverse. An ease-in/ease-out split, `t^k` or
/// `1-(1-t)^k` with `k = 2^(3|tension|)` never below 1, rather than one
/// `t^k` with `k` allowed below 1, whose derivative is infinite at
/// `t == 0` (heard and seen as a hard corner at the start of a stage).
#[inline]
pub fn envelope_curve(t: f32, tension: f32) -> f32 {
    curve(t, tension, curve_exponent(tension))
}

/// `k = 2^(3|tension|)` of a stage's tension; exactly 1 at tension 0.
#[inline]
fn curve_exponent(tension: f32) -> f32 {
    if tension == 0.0 {
        return 1.0;
    }
    2f32.powf(tension.clamp(-MAX_TENSION, MAX_TENSION).abs() * 3.0)
}

/// The curve exponents of the three curved stages, worked out once per
/// block by [`AdsrParams::exponents`] for [`Envelope::advance_with`].
#[derive(Clone, Copy, Debug)]
pub struct CurveExponents {
    attack: f32,
    decay: f32,
    release: f32,
}

impl AdsrParams {
    /// For a caller that advances several envelopes per sample on the
    /// same params: compute this once per block, not per envelope.
    pub fn exponents(&self) -> CurveExponents {
        CurveExponents {
            attack: curve_exponent(self.attack_tension),
            decay: curve_exponent(self.decay_tension),
            release: curve_exponent(self.release_tension),
        }
    }
}

/// [`envelope_curve`] with the exponent given. Tension 0 (-0.0 too) takes
/// the `>= 0` branch where `t.powf(1.0)` is exactly `t`; testing the
/// exponent instead would change the bits of a tiny negative tension.
#[inline]
fn curve(t: f32, tension: f32, exponent: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if tension == 0.0 {
        return t;
    }
    let tension = tension.clamp(-MAX_TENSION, MAX_TENSION);
    if tension >= 0.0 {
        t.powf(exponent)
    } else {
        1.0 - (1.0 - t).powf(exponent)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Stage {
    /// Silent: never triggered, or released all the way down. The voice
    /// that owns it is done.
    #[default]
    Idle,
    /// Waiting out `AdsrParams::delay_secs`; entered only when it is above
    /// 0, at the first advance after a trigger.
    Delay,
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
}

/// AHDSR with per-stage tension. A retrigger keeps the old level until
/// the first advance.
///
/// A note-off enters Release from the current level, so there is no
/// jump. A note-off before Sustain also keeps following the curve the
/// held note would have taken, and the level is the lower of the two:
/// with a short decay to a low sustain and a long release, a tap would
/// otherwise release from full level and ring longer and louder than
/// holding the key. The envelope ends when either curve reaches silence.
/// [`AdsrParams::release_follows_held`] switches that held curve off.
#[derive(Clone, Copy, Default, Debug)]
pub struct Envelope {
    stage: Stage,
    elapsed: f32,
    level: f32,
    release_start_level: f32,
    /// While releasing, where the held note would be now (Attack, Hold,
    /// Decay or Sustain); `Idle` when not followed.
    held_stage: Stage,
    held_elapsed: f32,
    /// Where the Attack starts: 0 after [`Envelope::trigger`], the level
    /// it was at after [`Envelope::retrigger`].
    attack_from: f32,
    /// A trigger not yet advanced: the first advance enters the Delay
    /// when the params have one.
    delay_pending: bool,
}

impl Envelope {
    /// An envelope already in Attack from silence.
    pub fn triggered() -> Self {
        let mut env = Self::default();
        env.trigger();
        env
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }

    pub fn is_idle(&self) -> bool {
        self.stage == Stage::Idle
    }

    /// The level the last `advance` returned (0 before the first).
    pub fn level(&self) -> f32 {
        self.level
    }

    pub fn trigger(&mut self) {
        self.stage = Stage::Attack;
        self.elapsed = 0.0;
        self.held_stage = Stage::Idle;
        self.attack_from = 0.0;
        self.delay_pending = true;
    }

    /// Starts the Attack again from the level it is at now (a mono
    /// synth's next note): it rises from there to full over the Attack
    /// time along the same curve, so a retrigger never drops to 0 and
    /// clicks. From silence it is [`Self::trigger`].
    pub fn retrigger(&mut self) {
        let from = if self.stage == Stage::Idle {
            0.0
        } else {
            self.level.clamp(0.0, 1.0)
        };
        self.trigger();
        self.attack_from = from;
    }

    /// Enters Release. A second note-off while releasing changes nothing.
    pub fn release(&mut self) {
        if self.stage == Stage::Idle || self.stage == Stage::Release {
            return;
        }
        self.held_stage = match self.stage {
            // From Sustain the held curve is the sustain itself, never
            // below the release curve, so that release stays as it was.
            Stage::Sustain => Stage::Idle,
            s => s,
        };
        self.held_elapsed = self.elapsed;
        self.release_start_level = self.level;
        self.stage = Stage::Release;
        self.elapsed = 0.0;
    }

    /// For params that change under a sounding envelope, called with the old
    /// and the new: the time run in the current stage keeps its share of the
    /// stage, so the level does not jump. The held curve of a release is not
    /// moved.
    pub fn retime(&mut self, old: &AdsrParams, new: &AdsrParams) {
        let secs = |p: &AdsrParams| match self.stage {
            Stage::Delay => p.delay_secs,
            Stage::Attack => min_stage_secs(p.attack_secs),
            Stage::Hold => p.hold_secs,
            Stage::Decay => decay_stage_secs(p),
            Stage::Release => falling_stage_secs(p.release_secs, p.fall),
            Stage::Idle | Stage::Sustain => 0.0,
        };
        let mut by = secs(new) / secs(old);
        // An exponential Decay's level goes with the sustain too, as `ln`.
        if self.stage == Stage::Decay && new.fall == Fall::Exponential {
            let depth = |p: &AdsrParams| match p.sustain_level {
                s if s > 0.0 => s.ln().max(-p.exp_depth),
                _ => -p.exp_depth,
            };
            by *= depth(old) / depth(new);
        }
        // A shaped one too: by the share of the curve that ends at the sustain.
        if self.stage == Stage::Decay && new.fall == Fall::Shaped {
            let share =
                |p: &AdsrParams| shape_curve_inverse(1.0 - p.sustain_level, p.decay_tension);
            by *= share(old) / share(new);
        }
        if by.is_finite() {
            self.elapsed *= by;
        }
    }

    /// Advances by `dt` seconds and returns the new level (0..1).
    #[inline]
    pub fn advance(&mut self, dt: f32, p: &AdsrParams) -> f32 {
        self.step(dt, p, None)
    }

    /// [`Self::advance`] with `exps` given; they must come from this `p` (`p.exponents()`).
    #[inline]
    pub fn advance_with(&mut self, dt: f32, p: &AdsrParams, exps: &CurveExponents) -> f32 {
        self.step(dt, p, Some(exps))
    }

    /// One step. Without `exps` only the curve being followed works its exponent out, so a
    /// plain `advance` costs no more than one exponent per curve, and nothing in Sustain.
    #[inline(always)]
    fn step(&mut self, dt: f32, p: &AdsrParams, exps: Option<&CurveExponents>) -> f32 {
        if self.delay_pending {
            self.delay_pending = false;
            if p.delay_secs > 0.0 && self.stage == Stage::Attack {
                self.stage = Stage::Delay;
            }
        }
        match self.stage {
            Stage::Idle => self.level = 0.0,
            Stage::Release => {
                let release_s = falling_stage_secs(p.release_secs, p.fall);
                self.elapsed += dt;
                let t = (self.elapsed / release_s).min(1.0);
                let exponent =
                    exps.map_or_else(|| curve_exponent(p.release_tension), |e| e.release);
                self.level = self.release_start_level * release_factor_with(t, p, exponent);
                let mut held_silent = false;
                if p.release_follows_held && self.held_stage != Stage::Idle {
                    let held = advance_held(
                        &mut self.held_stage,
                        &mut self.held_elapsed,
                        self.attack_from,
                        dt,
                        p,
                        exps,
                    );
                    if held < self.level {
                        self.level = held;
                    }
                    held_silent = self.held_stage == Stage::Sustain && held <= 0.0;
                }
                if self.elapsed >= release_s || held_silent {
                    self.stage = Stage::Idle;
                    self.held_stage = Stage::Idle;
                    self.level = 0.0;
                }
            }
            Stage::Sustain if p.end_at_zero_sustain && p.sustain_level <= 0.0 => {
                self.stage = Stage::Idle;
                self.level = 0.0;
            }
            _ => {
                self.level = advance_held(
                    &mut self.stage,
                    &mut self.elapsed,
                    self.attack_from,
                    dt,
                    p,
                    exps,
                )
            }
        }
        self.level
    }
}

/// One step of the held part (Attack, Hold, Decay, Sustain) by `dt`
/// seconds, returning its level: shared by a held note and the held
/// curve a released one still follows.
#[inline]
fn advance_held(
    stage: &mut Stage,
    elapsed: &mut f32,
    attack_from: f32,
    dt: f32,
    p: &AdsrParams,
    exps: Option<&CurveExponents>,
) -> f32 {
    match *stage {
        // Holds where the Attack will start from, so a retrigger's delay
        // does not drop to silence and click.
        Stage::Delay => {
            *elapsed += dt;
            if *elapsed >= p.delay_secs {
                *stage = Stage::Attack;
                *elapsed = 0.0;
            }
            attack_from
        }
        Stage::Attack => {
            let attack_s = min_stage_secs(p.attack_secs);
            *elapsed += dt;
            let t = (*elapsed / attack_s).min(1.0);
            let exponent = exps.map_or_else(|| curve_exponent(p.attack_tension), |e| e.attack);
            let curve = match p.fall {
                Fall::Shaped => shape_curve(t, p.attack_tension),
                _ => curve(t, p.attack_tension, exponent),
            };
            // From 0 (every plain trigger) exactly the curve, bit for bit.
            let level = if attack_from == 0.0 {
                curve
            } else {
                attack_from + (1.0 - attack_from) * curve
            };
            if *elapsed >= attack_s {
                *stage = Stage::Hold;
                *elapsed = 0.0;
            }
            level
        }
        Stage::Hold => {
            *elapsed += dt;
            if *elapsed >= p.hold_secs {
                *stage = Stage::Decay;
                *elapsed = 0.0;
            }
            1.0
        }
        Stage::Decay => {
            let decay_s = decay_stage_secs(p);
            *elapsed += dt;
            let t = (*elapsed / decay_s).min(1.0);
            let exponent = exps.map_or_else(|| curve_exponent(p.decay_tension), |e| e.decay);
            let level = decay_level_with(t, p, exponent);
            if *elapsed >= decay_s {
                *stage = Stage::Sustain;
                *elapsed = 0.0;
            }
            level
        }
        Stage::Sustain => p.sustain_level.clamp(0.0, 1.0),
        Stage::Idle | Stage::Release => 0.0,
    }
}

/// A timed stage lasts at least 1 ms, so a zero time can't divide by
/// zero (and a NaN time falls back to it too).
#[inline]
fn min_stage_secs(s: f32) -> f32 {
    s.max(0.001)
}

/// The shortest exponential Decay or Release: falling 78 dB in less drops
/// by more than a fortieth of full scale in one sample at 48 kHz, a click.
pub const MIN_EXP_STAGE_SECS: f32 = 0.01;

/// How long a Decay or Release set to `secs` really lasts: at least 1 ms,
/// and at least [`MIN_EXP_STAGE_SECS`] when it falls exponentially.
#[inline]
pub fn falling_stage_secs(secs: f32, fall: Fall) -> f32 {
    match fall {
        Fall::Linear => min_stage_secs(secs),
        Fall::Exponential | Fall::Shaped => secs.max(MIN_EXP_STAGE_SECS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 48_000.0;

    #[test]
    fn envelope_curve_is_identity_at_zero_tension() {
        for i in 0..=10 {
            let t = i as f32 / 10.0;
            assert!((envelope_curve(t, 0.0) - t).abs() < 1e-5, "t={t}");
        }
    }

    #[test]
    fn a_shape_curve_is_sfzs_and_its_inverse_undoes_it() {
        for s in [-80.0, -10.3616, -1.0, 0.0, 2.0, 30.0] {
            for y in [0.0, 0.2, 0.9, 1.0] {
                let t = shape_curve_inverse(y, s);
                assert!((shape_curve(t, s) - y).abs() < 1e-4, "{s} {y}");
            }
        }
        let e = std::f32::consts::E;
        assert!((shape_curve(0.5, 1.0) - (e.sqrt() - 1.0) / (e - 1.0)).abs() < 1e-6);
        assert_eq!(shape_curve(0.5, f32::NAN), 0.5);
    }

    #[test]
    fn a_shaped_decay_keeps_its_level_when_the_sustain_moves() {
        let old = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.5,
            decay_tension: -3.0,
            sustain_level: 0.1,
            fall: Fall::Shaped,
            ..AdsrParams::DEFAULT
        };
        // The time to the sustain goes with the sustain.
        let secs = |s| 0.5 * shape_curve_inverse(1.0 - s, -3.0) / shape_curve_inverse(0.9, -3.0);
        for sustain in [0.6, 0.05] {
            let new = AdsrParams {
                decay_secs: secs(sustain),
                sustain_level: sustain,
                ..old
            };
            let mut env = Envelope::triggered();
            env.advance(1.0, &old);
            env.advance(1.0, &old);
            let before = env.advance(0.02, &old);
            env.retime(&old, &new);
            let after = env.advance(0.0, &new);
            assert!((before - after).abs() < 1e-3, "{sustain}: {before} {after}");
        }
    }

    #[test]
    fn envelope_curve_hits_the_formula_at_extremes() {
        // exponent = 2^(|tension|*3): 8 at tension +-1.
        assert!((envelope_curve(0.5, 1.0) - 0.5f32.powf(8.0)).abs() < 1e-4);
        assert!((envelope_curve(0.5, -1.0) - (1.0 - 0.5f32.powf(8.0))).abs() < 1e-4);
    }

    #[test]
    fn envelope_curve_has_no_singular_derivative_at_either_end() {
        const EPS: f32 = 1e-4;
        for i in 0..=20 {
            let tension = -1.0 + 2.0 * i as f32 / 20.0;
            let slope_at_0 = (envelope_curve(EPS, tension) - envelope_curve(0.0, tension)) / EPS;
            let slope_at_1 =
                (envelope_curve(1.0, tension) - envelope_curve(1.0 - EPS, tension)) / EPS;
            assert!(slope_at_0.is_finite() && slope_at_0.abs() < 1000.0);
            assert!(slope_at_1.is_finite() && slope_at_1.abs() < 1000.0);
        }
    }

    #[test]
    fn runs_attack_to_sustain_then_releases_to_idle() {
        let p = AdsrParams {
            delay_secs: 0.0,
            fall: Fall::Linear,
            attack_secs: 0.001,
            decay_secs: 0.001,
            sustain_level: 0.5,
            release_secs: 0.001,
            ..Default::default()
        };
        let mut env = Envelope::triggered();
        for _ in 0..500 {
            env.advance(DT, &p);
        }
        assert_eq!(env.stage(), Stage::Sustain);
        assert_eq!(env.advance(DT, &p), 0.5);
        env.release();
        for _ in 0..500 {
            env.advance(DT, &p);
        }
        assert!(env.is_idle());
    }

    #[test]
    fn the_hold_stage_keeps_full_level_before_decay_starts() {
        let p = AdsrParams {
            delay_secs: 0.0,
            fall: Fall::Linear,
            attack_secs: 0.001,
            hold_secs: 0.01,
            decay_secs: 0.001,
            sustain_level: 0.0,
            ..Default::default()
        };
        let mut env = Envelope::triggered();
        // Past the 1 ms attack, then well inside the 10 ms hold.
        for _ in 0..60 {
            env.advance(DT, &p);
        }
        for _ in 0..300 {
            let level = env.advance(DT, &p);
            assert!(
                (level - 1.0).abs() < 1e-4,
                "full level during Hold, got {level}"
            );
        }
    }

    /// Short attack, some hold, short decay, low sustain, long release:
    /// the settings where a tap used to ring past a held note.
    fn plucky() -> AdsrParams {
        AdsrParams {
            delay_secs: 0.0,
            fall: Fall::Linear,
            attack_secs: 0.002,
            attack_tension: 0.3,
            hold_secs: 0.02,
            decay_secs: 0.1,
            decay_tension: -0.5,
            sustain_level: 0.05,
            release_secs: 1.0,
            release_tension: 0.2,
            ..AdsrParams::DEFAULT
        }
    }

    /// The held note's levels, one per sample.
    fn held_curve(p: &AdsrParams, samples: usize) -> Vec<f32> {
        let mut env = Envelope::triggered();
        (0..samples).map(|_| env.advance(DT, p)).collect()
    }

    /// Levels of a note released after `held` samples, until idle (or
    /// `max` samples in all).
    fn tapped_curve(p: &AdsrParams, held: usize, max: usize) -> Vec<f32> {
        let mut env = Envelope::triggered();
        let mut out: Vec<f32> = (0..held).map(|_| env.advance(DT, p)).collect();
        env.release();
        while out.len() < max && !env.is_idle() {
            out.push(env.advance(DT, p));
        }
        out
    }

    #[test]
    fn a_tap_never_exceeds_the_held_curve() {
        let p = plucky();
        let held = held_curve(&p, 96_000);
        // Released during the hold, 10 ms in.
        let tap = tapped_curve(&p, 480, 96_000);
        for (i, (t, h)) in tap.iter().zip(&held).enumerate() {
            assert!(t <= h, "sample {i}: tap {t} above held {h}");
        }
        // 150 ms in, the held note sits at sustain and so does the tap,
        // where releasing from full level alone would still be near 0.9.
        assert!(tap[7_200] <= 0.05 + 1e-6, "{}", tap[7_200]);
    }

    #[test]
    fn a_tap_with_sustain_zero_ends_by_the_end_of_decay() {
        let p = AdsrParams {
            sustain_level: 0.0,
            ..plucky()
        };
        let tap = tapped_curve(&p, 480, 96_000);
        // Attack + hold + decay = 122 ms, well short of the 1 s release.
        let end_of_decay = (0.122 * 48_000.0) as usize + 2;
        assert!(tap.len() <= end_of_decay, "rang {} samples", tap.len());
        assert_eq!(*tap.last().unwrap(), 0.0);
    }

    #[test]
    fn a_release_from_sustain_is_bit_identical_to_the_plain_release_curve() {
        let p = plucky();
        let mut env = Envelope::triggered();
        for _ in 0..9_600 {
            env.advance(DT, &p);
        }
        assert_eq!(env.stage(), Stage::Sustain);
        env.release();
        let mut elapsed = 0.0f32;
        loop {
            let level = env.advance(DT, &p);
            elapsed += DT;
            if env.is_idle() {
                assert!(elapsed >= p.release_secs);
                break;
            }
            let shaped = envelope_curve(elapsed / p.release_secs, p.release_tension);
            assert_eq!(level, p.sustain_level * (1.0 - shaped));
        }
    }

    #[test]
    fn a_release_during_a_slow_attack_is_continuous_and_falling() {
        let p = AdsrParams {
            delay_secs: 0.0,
            fall: Fall::Linear,
            attack_secs: 2.0,
            attack_tension: 0.0,
            sustain_level: 0.8,
            release_secs: 0.5,
            release_tension: 0.0,
            ..plucky()
        };
        let curve = tapped_curve(&p, 24_000, 200_000);
        let at_off = curve[23_999];
        assert!((at_off - 0.25).abs() < 1e-3, "{at_off}");
        // No jump at the note-off: one sample of the release, no more.
        assert!((curve[24_000] - at_off).abs() < 1e-4);
        for w in curve[23_999..].windows(2) {
            assert!(w[1] <= w[0], "{} then {}", w[0], w[1]);
        }
        assert_eq!(*curve.last().unwrap(), 0.0);
    }

    #[test]
    fn a_pad_tap_follows_the_release_curve() {
        // High sustain, long release: the release curve is the lower one
        // once the decay has passed, so a tap sounds as it did.
        let p = AdsrParams {
            delay_secs: 0.0,
            fall: Fall::Linear,
            attack_secs: 0.005,
            attack_tension: 0.0,
            hold_secs: 0.0,
            decay_secs: 0.2,
            decay_tension: 0.0,
            sustain_level: 0.9,
            release_secs: 2.0,
            release_tension: 0.0,
            ..AdsrParams::DEFAULT
        };
        let tap = tapped_curve(&p, 480, 200_000);
        let from = tap[479];
        let mut elapsed = 0.0f32;
        for &level in &tap[480..tap.len() - 1] {
            elapsed += DT;
            let plain = from * (1.0 - envelope_curve(elapsed / p.release_secs, 0.0));
            assert!(level <= plain + 1e-6);
            if elapsed > 0.2 {
                assert_eq!(level, plain);
            }
        }
        // The whole release, give or take the f32 time sum's drift.
        let secs = (tap.len() - 480) as f32 * DT;
        assert!((secs - p.release_secs).abs() < 0.005, "{secs}");
    }

    #[test]
    fn a_second_note_off_does_not_restart_the_release() {
        let p = plucky();
        let mut a = Envelope::triggered();
        for _ in 0..9_600 {
            a.advance(DT, &p);
        }
        a.release();
        let mut b = a;
        for _ in 0..1_000 {
            a.advance(DT, &p);
            b.advance(DT, &p);
        }
        b.release();
        for _ in 0..1_000 {
            assert_eq!(a.advance(DT, &p), b.advance(DT, &p));
        }
    }

    fn padlike() -> AdsrParams {
        AdsrParams {
            delay_secs: 0.0,
            fall: Fall::Linear,
            attack_secs: 0.05,
            attack_tension: 0.3,
            hold_secs: 0.0,
            decay_secs: 0.1,
            decay_tension: -0.5,
            sustain_level: 0.6,
            release_secs: 1.0,
            release_tension: 0.2,
            ..AdsrParams::DEFAULT
        }
    }

    #[test]
    fn a_retrigger_rises_from_the_level_it_is_at() {
        let p = padlike();
        let mut env = Envelope::triggered();
        for _ in 0..19_200 {
            env.advance(DT, &p);
        }
        env.release();
        for _ in 0..4_800 {
            env.advance(DT, &p);
        }
        let before = env.level();
        assert!(before > 0.2 && before < 0.6, "{before}");
        env.retrigger();
        let mut last = before;
        for _ in 0..((p.attack_secs / DT) as usize + 10) {
            let level = env.advance(DT, &p);
            // No drop and no jump: each step at most a small rise.
            assert!(level >= last - 1e-6, "{level} < {last}");
            assert!(level - last < 0.002, "{last} -> {level}");
            last = level;
            if env.stage() != Stage::Attack {
                break;
            }
        }
        assert_eq!(last, 1.0);
        // A release mid-retrigger doesn't drop either: the held curve the
        // release follows rises from the same level.
        let mut env = Envelope::triggered();
        for _ in 0..19_200 {
            env.advance(DT, &p);
        }
        env.retrigger();
        env.advance(DT, &p);
        let at = env.level();
        env.release();
        let next = env.advance(DT, &p);
        assert!(at - next < 0.001, "{at} -> {next}");
    }

    #[test]
    fn a_delay_waits_in_silence_then_runs_the_envelope_unchanged() {
        let plain = plucky();
        let delayed = AdsrParams {
            delay_secs: 100.0 * DT,
            fall: Fall::Linear,
            ..plain
        };
        let without = held_curve(&plain, 2_000);
        let mut env = Envelope::triggered();
        let with: Vec<f32> = (0..2_100).map(|_| env.advance(DT, &delayed)).collect();
        // The delay's last step lands on frame 100 or 101 as the float
        // sum of steps falls.
        let start = with.iter().position(|l| *l > 0.0).unwrap();
        assert!(
            (100..=101).contains(&start),
            "silent while delayed: {start}"
        );
        assert_eq!(
            &with[start..],
            &without[..2_100 - start],
            "the same envelope, a delay later"
        );
    }

    #[test]
    fn a_zero_delay_never_enters_the_delay_stage() {
        let mut env = Envelope::triggered();
        env.advance(DT, &plucky());
        assert_ne!(env.stage(), Stage::Delay);
        assert_eq!(Envelope::triggered().stage(), Stage::Attack);
    }

    #[test]
    fn a_note_released_during_its_delay_stays_silent() {
        let p = AdsrParams {
            delay_secs: 0.01,
            fall: Fall::Linear,
            ..plucky()
        };
        let mut env = Envelope::triggered();
        for _ in 0..100 {
            env.advance(DT, &p);
        }
        assert_eq!(env.stage(), Stage::Delay);
        env.release();
        let levels: Vec<f32> = (0..48_000).map(|_| env.advance(DT, &p)).collect();
        assert!(levels.iter().all(|l| *l == 0.0));
        assert!(env.is_idle());
    }

    #[test]
    fn a_retrigger_holds_its_level_through_the_delay() {
        let p = AdsrParams {
            delay_secs: 0.001,
            fall: Fall::Linear,
            ..padlike()
        };
        let mut env = Envelope::triggered();
        for _ in 0..4_800 {
            env.advance(DT, &p);
        }
        let level = env.level();
        assert!(level > 0.1);
        env.retrigger();
        assert_eq!(env.advance(DT, &p), level);
    }

    fn exponential(p: AdsrParams) -> AdsrParams {
        AdsrParams {
            fall: Fall::Exponential,
            ..p
        }
    }

    #[test]
    fn an_exponential_release_falls_by_the_same_db_every_moment() {
        let p = exponential(AdsrParams {
            release_secs: 0.1,
            release_tension: 0.0,
            ..padlike()
        });
        let mut env = Envelope::triggered();
        for _ in 0..48_000 {
            env.advance(DT, &p);
        }
        let start = env.level();
        env.release();
        let levels: Vec<f32> = (0..4_800).map(|_| env.advance(DT, &p)).collect();
        let db = |l: f32| 20.0 * (l / start).log10();
        // A tenth of the time in, a tenth of the depth down; halfway, half.
        assert!(
            (db(levels[479]) - EXP_FLOOR_DB / 10.0).abs() < 0.3,
            "{}",
            db(levels[479])
        );
        assert!((db(levels[2_399]) - EXP_FLOOR_DB / 2.0).abs() < 0.3);
        env.advance(DT, &p);
        assert!(env.is_idle(), "ends at the release time");
    }

    fn decay_only(fall: Fall, sustain: f32, tension: f32) -> AdsrParams {
        AdsrParams {
            attack_secs: 0.0,
            hold_secs: 0.0,
            decay_secs: 1.0,
            decay_tension: tension,
            sustain_level: sustain,
            fall,
            ..AdsrParams::default()
        }
    }

    #[test]
    fn exp_decay_lands_on_sustain_at_the_decay_time() {
        for sustain in [0.5f32, 0.1, 0.01] {
            let p = decay_only(Fall::Exponential, sustain, 0.0);
            assert_eq!(decay_stage_secs(&p), 1.0);
            assert!((decay_level(1.0, &p) - sustain).abs() < 1e-3);
            for i in 0..10 {
                assert!(decay_level(i as f32 / 10.0, &p) > sustain, "{sustain} {i}");
            }
            let mut env = Envelope::triggered();
            let levels: Vec<f32> = (0..50_000).map(|_| env.advance(DT, &p)).collect();
            // 1 ms Attack, then the 1 s Decay.
            assert!(levels[48_000 - 200] > sustain + 1e-4);
            assert!((levels[48_000 + 100] - sustain).abs() < 1e-3);
            assert_eq!(env.stage(), Stage::Sustain);
        }
    }

    #[test]
    fn exp_decay_falls_at_a_constant_db_rate_with_zero_tension() {
        let p = decay_only(Fall::Exponential, 0.1, 0.0);
        let db = |u: f32| 20.0 * decay_level(u, &p).log10();
        let step = db(0.1) - db(0.0);
        for i in 1..10 {
            let u = i as f32 / 10.0;
            assert!((db(u + 0.1) - db(u) - step).abs() < 1e-3, "{u}");
        }
        assert!((db(1.0) + 20.0).abs() < 1e-3);
    }

    #[test]
    fn exp_decay_to_zero_sustain_is_unchanged() {
        for tension in [-0.5f32, 0.0, 0.5] {
            let p = decay_only(Fall::Exponential, 0.0, tension);
            for i in 0..=20 {
                let u = i as f32 / 20.0;
                let today = (-EXP_DEPTH * envelope_curve(u, tension)).exp();
                assert_eq!(decay_level(u, &p).to_bits(), today.to_bits());
            }
        }
    }

    #[test]
    fn linear_fall_is_unchanged() {
        let p = decay_only(Fall::Linear, 0.3, 0.0);
        assert_eq!(decay_stage_secs(&p), 1.0);
        assert!((decay_level(0.5, &p) - 0.65).abs() < 1e-6);
        assert!((decay_level(1.0, &p) - 0.3).abs() < 1e-6);
    }

    #[test]
    fn an_sfz_decay_converted_keeps_its_time_to_sustain() {
        // ln(2) / 9 of the time to the floor for a sustain of 0.5.
        let t = sfz_decay_to_stage_secs(1.0, 0.5, 0.0);
        assert!((t - 2f32.ln() / EXP_DEPTH).abs() < 1e-6);
        assert_eq!(sfz_decay_to_stage_secs(0.4, 0.0, 0.3), 0.4);
    }

    #[test]
    fn the_inverse_curve_undoes_the_curve() {
        for tension in [-1.0, -0.4, 0.0, 0.3, 1.0] {
            for i in 0..=10 {
                let t = i as f32 / 10.0;
                // Compared on the curve: near its flat end f32 can't tell
                // two times apart.
                let y = envelope_curve(t, tension);
                let again = envelope_curve(envelope_curve_inverse(y, tension), tension);
                assert!((again - y).abs() < 1e-4, "{tension} {t} {y} {again}");
            }
        }
    }

    #[test]
    fn a_retrigger_from_silence_is_a_trigger() {
        let p = padlike();
        let mut a = Envelope::triggered();
        let mut b = Envelope::default();
        b.retrigger();
        for _ in 0..20_000 {
            assert_eq!(a.advance(DT, &p).to_bits(), b.advance(DT, &p).to_bits());
        }
    }

    #[test]
    fn the_curve_and_advance_with_keep_the_bits_of_the_plain_power_formula() {
        let reference = |t: f32, tension: f32| {
            let t = t.clamp(0.0, 1.0);
            let tension = tension.clamp(-MAX_TENSION, MAX_TENSION);
            let exponent = 2f32.powf(tension.abs() * 3.0);
            if tension >= 0.0 {
                t.powf(exponent)
            } else {
                1.0 - (1.0 - t).powf(exponent)
            }
        };
        for tension in [0.0, -0.0, 1e-9, -1e-9, 0.3, -0.3, 1.0, -1.0] {
            for i in 0..=40 {
                let t = i as f32 / 40.0;
                let (got, want) = (envelope_curve(t, tension), reference(t, tension));
                assert_eq!(got.to_bits(), want.to_bits(), "t={t} tension={tension}");
            }
        }
        for tension in [0.0, 0.4, -0.7] {
            let p = AdsrParams {
                attack_secs: 0.01,
                decay_secs: 0.02,
                release_secs: 0.03,
                sustain_level: 0.5,
                attack_tension: tension,
                decay_tension: -tension,
                release_tension: tension,
                ..plucky()
            };
            let exps = p.exponents();
            for release_at in [100, 700, 3000] {
                let (mut a, mut b) = (Envelope::triggered(), Envelope::triggered());
                for n in 0..6000 {
                    if n == release_at {
                        a.release();
                        b.release();
                    }
                    let (plain, with) = (a.advance(DT, &p), b.advance_with(DT, &p, &exps));
                    assert_eq!(plain.to_bits(), with.to_bits(), "n={n} tension={tension}");
                }
            }
        }
    }

    /// SFZ's envelope as sfizz plays it: the depth of -90 dB, a release that
    /// drops the held curve, and a voice that ends where its decay reaches 0.
    #[test]
    fn a_deeper_fall_no_held_curve_and_an_end_at_sustain_zero_are_switches() {
        let p = AdsrParams {
            release_secs: 1.0,
            release_tension: 0.0,
            exp_depth: 10.3616,
            ..exponential(plucky())
        };
        let db = |p: &AdsrParams, after: usize| {
            let mut env = Envelope::triggered();
            (0..480).for_each(|_| _ = env.advance(DT, p));
            let from = env.level();
            env.release();
            (0..after).for_each(|_| _ = env.advance(DT, p));
            20.0 * (env.level() / from).log10()
        };
        // Released in the hold, where the held curve soon falls far below.
        let alone = AdsrParams {
            release_follows_held: false,
            ..p
        };
        assert!((db(&alone, 24_000) + 45.0).abs() < 0.2);
        // Just short of the release time, where the envelope ends.
        assert!((db(&alone, 47_520) + 89.1).abs() < 0.2);
        assert!(db(&p, 7_200) < db(&alone, 7_200) - 6.0);

        for end in [false, true] {
            let p = AdsrParams {
                sustain_level: 0.0,
                end_at_zero_sustain: end,
                ..p
            };
            let mut env = Envelope::triggered();
            (0..48_000).for_each(|_| _ = env.advance(DT, &p));
            assert_eq!(env.is_idle(), end);
        }
    }
}
