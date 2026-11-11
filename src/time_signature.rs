//! The meter, and the one place a time signature becomes a length.
//!
//! An engine beat is a quarter note everywhere: the tempo is quarter notes
//! per minute, a MIDI file's division is ticks per quarter, MIDI clock runs
//! 24 per quarter, and the project file stores positions in quarters. A
//! time signature `num/den` makes a bar `num` notes of value `1/den`, so a
//! bar is `num * 4 / den` quarters (6/8 = 3, 7/8 = 3.5, 2/2 = 4) and its
//! beat unit, what the metronome clicks and the grid's beat lines mark, is
//! `4 / den` quarters. `quarters_per_bar` is the single source of that rule;
//! everything that needs a bar length goes through it.
//!
//! Pure arithmetic on `Copy` values: safe on the audio thread.

/// Quarter notes in one bar of `num/den`. A zero numerator or denominator
/// counts as 1 (never a zero-length bar).
pub(crate) fn quarters_per_bar(num: u32, den: u32) -> f64 {
    num.max(1) as f64 * beat_unit_quarters(den)
}

/// Quarter notes in one beat unit of `/den`: 1 for quarters, 0.5 for
/// eighths, 2 for halves.
pub(crate) fn beat_unit_quarters(den: u32) -> f64 {
    4.0 / den.max(1) as f64
}

/// A time signature, carried as one value where both halves are needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TimeSignature {
    pub num: u32,
    pub den: u32,
}

impl TimeSignature {
    pub(crate) const COMMON: Self = Self { num: 4, den: 4 };

    pub(crate) const fn new(num: u32, den: u32) -> Self {
        Self { num, den }
    }

    /// What a project may carry: a numerator 1..=32 over a power-of-two
    /// denominator 1..=32 (so every bar is a whole number of generator ticks).
    pub(crate) fn is_supported(self) -> bool {
        (1..=32).contains(&self.num) && self.den.is_power_of_two() && self.den <= 32
    }

    /// The bar length in quarters (`quarters_per_bar`).
    pub(crate) fn quarters_per_bar(self) -> f64 {
        quarters_per_bar(self.num, self.den)
    }

    /// The bar length in quarters as the GUI's `f32` beats.
    pub(crate) fn bar_beats(self) -> f32 {
        self.quarters_per_bar() as f32
    }

    /// The beat unit in quarters (`beat_unit_quarters`).
    pub(crate) fn beat_unit(self) -> f64 {
        beat_unit_quarters(self.den)
    }

    /// Beat units in one bar: the numerator, at least 1.
    pub(crate) fn units_per_bar(self) -> u32 {
        self.num.max(1)
    }

    /// One bar in ticks at `ticks_per_quarter`, rounded to the nearest
    /// tick (exact for every power-of-two denominator up to the tick
    /// rate's own factor of two).
    pub(crate) fn bar_ticks(self, ticks_per_quarter: u32) -> u32 {
        ((self.quarters_per_bar() * ticks_per_quarter as f64).round() as u32).max(1)
    }
}

/// What a vertical grid line marks, strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GridLine {
    /// A bar start, at true bar lengths.
    Bar,
    /// A beat unit of the denominator (an eighth in 6/8, a half in 2/2).
    Beat,
    /// A snap-grid subdivision: a quarter divided into `grid_division`.
    Sub,
}

/// Every grid line from the start of the first through the end of the last of
/// `bars` (whole bars of `meter`, counted from 0), as
/// (position in quarters, kind), in order, one per position: bar lines,
/// beat-unit lines, and the snap grid's lines (`1/grid_division` of a
/// quarter, the engine beat the snap works in) where neither falls.
/// Worked in integer ticks, so bars and units land exactly.
pub(crate) fn grid_lines(
    meter: TimeSignature,
    grid_division: u32,
    bars: std::ops::RangeInclusive<u32>,
) -> impl Iterator<Item = (f32, GridLine)> {
    // Ticks per quarter: a multiple of the snap division and of every
    // power-of-two denominator up to 128.
    let division = grid_division.max(1) as u64;
    let per_quarter = division * 32;
    let sub = 32;
    let unit = (per_quarter * 4 / meter.den.max(1) as u64).max(1);
    let bar = unit * meter.units_per_bar() as u64;
    let step = gcd(sub, unit);
    let first = bar * *bars.start() as u64 / step;
    let last = bar * *bars.end() as u64 / step;
    (first..=last).filter_map(move |i| {
        let tick = i * step;
        let kind = if tick.is_multiple_of(bar) {
            GridLine::Bar
        } else if tick.is_multiple_of(unit) {
            GridLine::Beat
        } else if tick.is_multiple_of(sub) {
            GridLine::Sub
        } else {
            return None;
        };
        Some(((tick as f64 / per_quarter as f64) as f32, kind))
    })
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

impl Default for TimeSignature {
    fn default() -> Self {
        Self::COMMON
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarters_per_bar_table() {
        let table = [
            ((4, 4), 4.0, 1.0),
            ((3, 4), 3.0, 1.0),
            ((2, 4), 2.0, 1.0),
            ((5, 4), 5.0, 1.0),
            ((2, 2), 4.0, 2.0),
            ((3, 2), 6.0, 2.0),
            ((6, 8), 3.0, 0.5),
            ((7, 8), 3.5, 0.5),
            ((5, 8), 2.5, 0.5),
            ((9, 8), 4.5, 0.5),
            ((12, 8), 6.0, 0.5),
            ((7, 16), 1.75, 0.25),
        ];
        for ((num, den), bar, unit) in table {
            assert_eq!(quarters_per_bar(num, den), bar, "{num}/{den}");
            assert_eq!(beat_unit_quarters(den), unit, "/{den}");
            let ts = TimeSignature::new(num, den);
            assert_eq!(ts.quarters_per_bar(), bar);
            assert_eq!(ts.units_per_bar() as f64 * ts.beat_unit(), bar);
        }
    }

    #[test]
    fn supported_meters() {
        for (num, den) in [(4, 4), (6, 8), (7, 8), (2, 2), (12, 8), (1, 1), (32, 32)] {
            assert!(TimeSignature::new(num, den).is_supported(), "{num}/{den}");
        }
        for (num, den) in [(0, 4), (4, 0), (4, 3), (4, 64), (33, 4), (7, 12)] {
            assert!(!TimeSignature::new(num, den).is_supported(), "{num}/{den}");
        }
    }

    #[test]
    fn degenerate_halves_count_as_one() {
        assert_eq!(quarters_per_bar(0, 4), 1.0);
        assert_eq!(quarters_per_bar(4, 0), 16.0);
    }

    fn lines(num: u32, den: u32, division: u32, bars: u32) -> Vec<(f32, GridLine)> {
        grid_lines(TimeSignature::new(num, den), division, 0..=bars).collect()
    }

    #[test]
    fn four_four_grid_is_quarter_beats_and_four_quarter_bars() {
        use GridLine::*;
        assert_eq!(
            lines(4, 4, 1, 1),
            [
                (0.0, Bar),
                (1.0, Beat),
                (2.0, Beat),
                (3.0, Beat),
                (4.0, Bar)
            ]
        );
        let with_subs = lines(4, 4, 4, 2);
        assert_eq!(with_subs.len(), 33);
        assert_eq!(with_subs[1], (0.25, Sub));
        assert_eq!(with_subs[4], (1.0, Beat));
        assert_eq!(with_subs[16], (4.0, Bar));
    }

    #[test]
    fn eighth_meters_draw_eighth_beats_and_true_bars() {
        use GridLine::*;
        let six = lines(6, 8, 1, 2);
        let bars: Vec<f32> = six.iter().filter(|l| l.1 == Bar).map(|l| l.0).collect();
        assert_eq!(bars, [0.0, 3.0, 6.0]);
        assert_eq!(six.iter().filter(|l| l.1 == Beat).count(), 10);
        assert_eq!(six[1], (0.5, Beat));
        let seven = lines(7, 8, 1, 2);
        let bars: Vec<f32> = seven.iter().filter(|l| l.1 == Bar).map(|l| l.0).collect();
        assert_eq!(bars, [0.0, 3.5, 7.0]);
        assert_eq!(seven.len(), 15);
        // A 1/4 snap grid adds sixteenths between the eighths.
        let fine = lines(7, 8, 4, 1);
        assert_eq!(&fine[..3], [(0.0, Bar), (0.25, Sub), (0.5, Beat)]);
        assert_eq!(fine.last(), Some(&(3.5, Bar)));
    }

    #[test]
    fn two_two_beats_are_halves_with_quarters_on_the_snap_grid() {
        use GridLine::*;
        assert_eq!(
            lines(2, 2, 1, 1),
            [(0.0, Bar), (1.0, Sub), (2.0, Beat), (3.0, Sub), (4.0, Bar)]
        );
    }

    #[test]
    fn bar_ticks_are_exact_at_24_per_quarter() {
        assert_eq!(TimeSignature::new(4, 4).bar_ticks(24), 96);
        assert_eq!(TimeSignature::new(6, 8).bar_ticks(24), 72);
        assert_eq!(TimeSignature::new(7, 8).bar_ticks(24), 84);
        assert_eq!(TimeSignature::new(5, 16).bar_ticks(24), 30);
    }
}
