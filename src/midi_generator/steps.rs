//! The row operations every step sequencer shares (the Schrittmacher's and the Groovebox's
//! row menus): a row is a slice of levels (0 = off, `NORMAL_LEVEL` the row's own hit,
//! `ACCENT_LEVEL` an accent), optionally with a pitch and a pan per step beside it, and an
//! operation touches only the first `length` steps. A step plays at its level scaled by the
//! row's velocity (`played_velocity`), so turning a row's velocity down makes every step
//! quieter in proportion while its colour, which follows the level, stays. An off step's
//! pitch and pan are always neutral, so a step that comes back on starts plain.

use xorshift::XorShift64Star;

/// The spacings the row menu's Fill entries offer: Fill n lights steps 1, 1 + n, 1 + 2n, ...
pub(crate) const FILL_SPACINGS: [u8; 4] = [2, 3, 4, 6];

/// A step's pitch range, in semitones either way: the Tuning expression's.
pub(crate) const PITCH_RANGE: i8 = 12;
/// A step's pan range in steps of 5 % either way (the piano roll's pan snap), so +20 is
/// fully right.
pub(crate) const PAN_STEPS: i8 = 20;
/// A step at the row's own velocity: what a click sets.
pub(crate) const NORMAL_LEVEL: u8 = 100;
/// An accent, the top of a click's cycle: 1.27 times the row's velocity, capped at 127.
pub(crate) const ACCENT_LEVEL: u8 = 127;

/// The MIDI velocity a step at `level` plays in a row of velocity `row_velocity`: the row's
/// velocity at `NORMAL_LEVEL`, every other level in proportion, capped at 127, never below 1
/// for a lit step; 0 stays off.
pub(crate) fn played_velocity(level: u8, row_velocity: u8) -> u8 {
    if level == 0 {
        return 0;
    }
    let scaled = (u32::from(level) * u32::from(row_velocity) + u32::from(NORMAL_LEVEL) / 2)
        / u32::from(NORMAL_LEVEL);
    scaled.clamp(1, 127) as u8
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Nudge {
    Left,
    Right,
}

/// One row's lanes, borrowed for an operation.
pub(crate) struct StepRow<'a> {
    pub(crate) velocity: &'a mut [u8],
    pub(crate) pitch: Option<&'a mut [i8]>,
    pub(crate) pan: Option<&'a mut [i8]>,
}

impl<'a> StepRow<'a> {
    /// A row of velocities alone.
    #[cfg(test)]
    pub(crate) fn plain(velocity: &'a mut [u8]) -> Self {
        Self {
            velocity,
            pitch: None,
            pan: None,
        }
    }

    fn used(&self, length: usize) -> usize {
        length
            .clamp(1, self.velocity.len().max(1))
            .min(self.velocity.len())
    }

    /// Every off step's pitch and pan back to neutral.
    fn neutralize_off(&mut self) {
        for lane in [self.pitch.as_deref_mut(), self.pan.as_deref_mut()]
            .into_iter()
            .flatten()
        {
            for (value, &velocity) in lane.iter_mut().zip(self.velocity.iter()) {
                if velocity == 0 {
                    *value = 0;
                }
            }
        }
    }
}

/// Rotates the first `length` steps one place, wrapping; pitch and pan move with them.
pub(crate) fn nudge(row: &mut StepRow, length: usize, dir: Nudge) {
    let used = row.used(length);
    let rotate = |part: &mut [_]| match dir {
        Nudge::Left => part.rotate_left(1),
        Nudge::Right => part.rotate_right(1),
    };
    rotate(&mut row.velocity[..used]);
    for lane in [row.pitch.as_deref_mut(), row.pan.as_deref_mut()]
        .into_iter()
        .flatten()
    {
        let used = used.min(lane.len());
        match dir {
            Nudge::Left => lane[..used].rotate_left(1),
            Nudge::Right => lane[..used].rotate_right(1),
        }
    }
}

/// Every `every`-th step from the first becomes a normal hit, every other one off (FL's
/// "fill each n steps": the row is replaced, pitch and pan cleared); steps past `length` are
/// left.
pub(crate) fn fill(row: &mut StepRow, length: usize, every: u8) {
    let used = row.used(length);
    let every = usize::from(every.max(1));
    for (i, s) in row.velocity[..used].iter_mut().enumerate() {
        *s = if i % every == 0 { NORMAL_LEVEL } else { 0 };
    }
    for lane in [row.pitch.as_deref_mut(), row.pan.as_deref_mut()]
        .into_iter()
        .flatten()
    {
        let used = used.min(lane.len());
        lane[..used].fill(0);
    }
}

/// Every step off, past the length too.
pub(crate) fn clear(row: &mut StepRow) {
    row.velocity.fill(0);
    row.neutralize_off();
}

/// How likely `randomize` lights a step, by where it falls in its group of four (a beat of
/// sixteenths): the beat itself, the eighth between beats, the two sixteenths. About four
/// hits in sixteen steps, most of them on the beat; an even half was too busy.
const RANDOM_HIT_CHANCE: [f32; 4] = [0.5, 0.125, 0.25, 0.125];

/// Share of the lit steps `randomize` makes an accent.
const RANDOM_ACCENT_SHARE: f32 = 0.25;

/// A sparse random pattern, weighted to the beat (`RANDOM_HIT_CHANCE`); steps past `length`
/// are left. A step that stays lit keeps its pitch and pan.
pub(crate) fn randomize(row: &mut StepRow, length: usize, rng: &mut XorShift64Star) {
    let used = row.used(length);
    for (i, s) in row.velocity[..used].iter_mut().enumerate() {
        let lit = rng.next_f32() < RANDOM_HIT_CHANCE[i % 4];
        let accent = rng.next_f32() < RANDOM_ACCENT_SHARE;
        *s = match (lit, accent) {
            (false, _) => 0,
            (true, false) => NORMAL_LEVEL,
            (true, true) => ACCENT_LEVEL,
        };
    }
    row.neutralize_off();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_plays_its_level_scaled_by_the_rows_velocity() {
        assert_eq!(played_velocity(0, 100), 0, "off stays off");
        assert_eq!(played_velocity(NORMAL_LEVEL, 100), 100);
        assert_eq!(
            played_velocity(NORMAL_LEVEL, 60),
            60,
            "a normal hit is the row's velocity"
        );
        assert_eq!(
            played_velocity(ACCENT_LEVEL, 60),
            76,
            "an accent 1.27 times it"
        );
        assert_eq!(played_velocity(ACCENT_LEVEL, 127), 127, "capped");
        assert_eq!(played_velocity(50, 60), 30, "every level in proportion");
        assert_eq!(played_velocity(1, 1), 1, "a lit step never goes silent");
    }
    const OFF: u8 = 0;
    const NORMAL: u8 = NORMAL_LEVEL;
    const ACCENT: u8 = ACCENT_LEVEL;

    #[test]
    fn nudge_rotates_within_length_and_wraps_and_carries_pitch_and_pan() {
        let mut v = [OFF; 16];
        let mut pitch = [0i8; 16];
        let mut pan = [0i8; 16];
        v[0] = NORMAL;
        v[1] = ACCENT;
        v[5] = NORMAL;
        pitch[1] = 3;
        pan[1] = -4;
        let mut row = StepRow {
            velocity: &mut v,
            pitch: Some(&mut pitch),
            pan: Some(&mut pan),
        };
        nudge(&mut row, 4, Nudge::Left);
        assert_eq!(&row.velocity[..4], [ACCENT, OFF, OFF, NORMAL]);
        assert_eq!(row.velocity[5], NORMAL);
        assert_eq!(row.pitch.as_deref().unwrap()[0], 3);
        assert_eq!(row.pan.as_deref().unwrap()[0], -4);
        nudge(&mut row, 4, Nudge::Right);
        assert_eq!(&row.velocity[..4], [NORMAL, ACCENT, OFF, OFF]);
        assert_eq!(row.pitch.as_deref().unwrap()[1], 3);
    }

    #[test]
    fn fill_lights_every_nth_step_within_length_and_clears_the_rest() {
        let mut s = [ACCENT; 16];
        let mut pitch = [5i8; 16];
        let mut row = StepRow {
            velocity: &mut s,
            pitch: Some(&mut pitch),
            pan: None,
        };
        fill(&mut row, 12, 3);
        assert_eq!(
            &row.velocity[..7],
            [NORMAL, OFF, OFF, NORMAL, OFF, OFF, NORMAL]
        );
        assert_eq!(row.velocity[9], NORMAL);
        assert_eq!(
            &row.velocity[12..],
            [ACCENT; 4],
            "steps past the length are left"
        );
        assert_eq!(
            row.pitch.as_deref().unwrap()[0],
            0,
            "a filled step starts plain"
        );
        assert_eq!(row.pitch.as_deref().unwrap()[12], 5);
        for every in FILL_SPACINGS {
            let mut s = [OFF; 16];
            fill(&mut StepRow::plain(&mut s), 16, every);
            let lit: Vec<usize> = (0..16).filter(|&i| s[i] > 0).collect();
            let expected: Vec<usize> = (0..16).step_by(usize::from(every)).collect();
            assert_eq!(lit, expected, "Fill {every}");
        }
    }

    #[test]
    fn clear_empties_every_step() {
        let mut s = [ACCENT; 16];
        clear(&mut StepRow::plain(&mut s));
        assert_eq!(s, [OFF; 16]);
    }

    #[test]
    fn randomize_is_pinned_by_its_seed_and_keeps_lit_steps_pitch() {
        let draw = |seed| {
            let mut s = [OFF; 16];
            randomize(
                &mut StepRow::plain(&mut s),
                16,
                &mut XorShift64Star::new(seed),
            );
            s
        };
        assert_eq!(draw(7), draw(7));
        assert_ne!(draw(7), draw(8));
        let mut s = [NORMAL; 16];
        let mut pitch = [2i8; 16];
        let mut row = StepRow {
            velocity: &mut s,
            pitch: Some(&mut pitch),
            pan: None,
        };
        randomize(&mut row, 16, &mut XorShift64Star::new(3));
        for i in 0..16 {
            let p = row.pitch.as_deref().unwrap()[i];
            assert_eq!(p, if row.velocity[i] > 0 { 2 } else { 0 }, "step {i}");
        }
    }

    #[test]
    fn a_row_works_at_any_length() {
        let mut s = [OFF; 32];
        fill(&mut StepRow::plain(&mut s), 32, 4);
        assert_eq!(s.iter().filter(|&&v| v > 0).count(), 8);
        let mut s = [OFF; 3];
        fill(&mut StepRow::plain(&mut s), 99, 2);
        assert_eq!(s, [NORMAL, OFF, NORMAL]);
    }

    #[test]
    fn randomize_lights_about_four_in_sixteen_mostly_on_the_beat() {
        const ROWS: u32 = 2_000;
        let mut rng = XorShift64Star::new(99);
        let mut level = [0u32; 3];
        let mut lit_at = [0u32; 4];
        for _ in 0..ROWS {
            let mut s = [OFF; 16];
            randomize(&mut StepRow::plain(&mut s), 16, &mut rng);
            for (i, st) in s.into_iter().enumerate() {
                let bucket = match st {
                    OFF => 0,
                    NORMAL => 1,
                    ACCENT => 2,
                    other => panic!("a velocity outside the three: {other}"),
                };
                level[bucket] += 1;
                if st > 0 {
                    lit_at[i % 4] += 1;
                }
            }
        }
        let hits_per_row = (level[1] + level[2]) as f32 / ROWS as f32;
        assert!((hits_per_row - 4.0).abs() < 0.2, "{level:?}");
        let accents = level[2] as f32 / (level[1] + level[2]) as f32;
        assert!((accents - 0.25).abs() < 0.03, "{level:?}");
        // Four positions of each kind per row: the beat lit half the time, the eighth a
        // quarter, each sixteenth an eighth.
        let share = |i: usize| lit_at[i] as f32 / (4 * ROWS) as f32;
        for (i, want) in RANDOM_HIT_CHANCE.into_iter().enumerate() {
            assert!((share(i) - want).abs() < 0.03, "position {i}: {lit_at:?}");
        }
    }

    #[test]
    fn randomize_leaves_steps_past_length() {
        let mut s = [ACCENT; 16];
        randomize(&mut StepRow::plain(&mut s), 4, &mut XorShift64Star::new(1));
        assert!(s[4..].iter().all(|&x| x == ACCENT));
    }
}
