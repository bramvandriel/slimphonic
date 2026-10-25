//! Schrittmacher: a multi-row step sequencer (after Bitwig's Stepwise), one pitch per row.
//! Each row is a bank of up to 16 steps with its own rate and length, so rows
//! of different lengths drift against each other (polymeter).

use super::{
    into_midi_notes, ticks_to_beats, Phase, Rendered, TickNote, CYCLE_CAP_BARS, TICKS_PER_BEAT,
};
use crate::computer_keyboard::KeyboardScale;
use crate::time_signature::TimeSignature;
use xorshift::XorShift64Star;

pub(crate) const STEPS: usize = 16;
pub(crate) const ROWS: usize = 8;
/// The notes a row can play: C0..=B8.
pub(crate) const NOTE_RANGE: std::ops::RangeInclusive<u8> = 12..=119;
/// An accented step's velocity: the loudest there is.
pub(crate) const ACCENT_VELOCITY: u8 = 127;
/// A row's default velocity in a fresh Init.
const DEFAULT_VELOCITY: u8 = 100;

/// One step's duration.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Rate {
    N32,
    N16T,
    N16,
    N8T,
    N8,
    N4T,
    N4,
    N2,
    Bar,
}

impl Rate {
    pub(crate) const ALL: [Rate; 9] = [
        Rate::N32,
        Rate::N16T,
        Rate::N16,
        Rate::N8T,
        Rate::N8,
        Rate::N4T,
        Rate::N4,
        Rate::N2,
        Rate::Bar,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Rate::N32 => "1/32",
            Rate::N16T => "1/16T",
            Rate::N16 => "1/16",
            Rate::N8T => "1/8T",
            Rate::N8 => "1/8",
            Rate::N4T => "1/4T",
            Rate::N4 => "1/4",
            Rate::N2 => "1/2",
            Rate::Bar => "Bar",
        }
    }

    /// One step in ticks; `Bar` is one true bar of the time signature
    /// (`TimeSignature::bar_ticks`: 72 ticks in 6/8, 84 in 7/8).
    pub(crate) fn ticks(self, ts: TimeSignature) -> u32 {
        match self {
            Rate::N32 => 3,
            Rate::N16T => 4,
            Rate::N16 => 6,
            Rate::N8T => 8,
            Rate::N8 => 12,
            Rate::N4T => 16,
            Rate::N4 => 24,
            Rate::N2 => 48,
            Rate::Bar => ts.bar_ticks(TICKS_PER_BEAT),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    /// Each step sounds for the first half of its duration.
    Pulse,
    /// Each step sounds for its whole duration; a run of adjacent steps is one note.
    Gate,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Row {
    pub note: u8,
    pub rate: Rate,
    /// 1..=16; steps past it are kept but silent.
    pub length: u8,
    /// The default velocity: what a left click on a step sets. An accent is
    /// always [`ACCENT_VELOCITY`].
    pub velocity: u8,
    /// -100..=100 percent of one step.
    pub offset_pct: i8,
    pub mute: bool,
    pub solo: bool,
    /// Each step's velocity, 0 = off.
    pub steps: [u8; STEPS],
}

impl Row {
    fn steps_in_use(&self) -> usize {
        (self.length as usize).clamp(1, STEPS)
    }

    fn row_cycle(&self, ts: TimeSignature) -> u32 {
        self.steps_in_use() as u32 * self.rate.ticks(ts)
    }

    /// The row's notes for one tile of `row_cycle` ticks, unsorted.
    fn render_tile(&self, mode: Mode, ts: TimeSignature) -> Vec<TickNote> {
        let rt = self.rate.ticks(ts);
        let cycle = self.row_cycle(ts);
        let offset = self.offset_pct.clamp(-100, 100) as i64 * rt as i64 / 100;
        // (landing tick, velocity) of each on-step; an offset can reorder them.
        let mut landings: Vec<(u32, u8)> = (0..self.steps_in_use())
            .filter(|&i| self.steps[i] > 0)
            .map(|i| {
                let at = (i as i64 * rt as i64 + offset).rem_euclid(cycle as i64) as u32;
                (at, self.steps[i].min(127))
            })
            .collect();
        landings.sort_unstable();

        // Nothing crosses the tile's end: the loop point is a note boundary.
        let note_at = |start: u32, wanted: u32, velocity: u8| TickNote {
            note: self.note,
            start,
            length: wanted.clamp(1, cycle - start),
            velocity,
        };
        let mut out = Vec::with_capacity(landings.len());
        match mode {
            Mode::Pulse => {
                for &(start, velocity) in &landings {
                    out.push(note_at(start, rt / 2, velocity));
                }
            }
            Mode::Gate => {
                let mut i = 0;
                while i < landings.len() {
                    let (start, velocity) = landings[i];
                    let mut end = start + rt;
                    while i + 1 < landings.len() && landings[i + 1].0 == end {
                        i += 1;
                        end += rt;
                    }
                    out.push(note_at(start, end - start, velocity));
                    i += 1;
                }
            }
        }
        out
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Schrittmacher {
    /// Where step 1 sits; read by the placement code, not by `render`.
    pub phase: Phase,
    pub rows: Vec<Row>,
    pub mode: Mode,
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

impl Schrittmacher {
    /// Eight rows on the Drum Kit's pads 1-8 (notes 36..=43), pad 1 on the bottom
    /// row with a kick on the beat, so a fresh drop makes a sound. A drop in the DAW
    /// uses [`Schrittmacher::init_for`] instead.
    pub(crate) fn init() -> Self {
        Self::with_notes(|k| 36 + k as u8)
    }

    /// Eight rows on a scale, the bottom row the root and each row above the next
    /// degree (wrapping into the next octave, clamped into `NOTE_RANGE`), four hits on the root.
    pub(crate) fn init_for(root: u8, scale: KeyboardScale) -> Self {
        let intervals = scale.intervals();
        Self::with_notes(|k| {
            let semitones = intervals[k % intervals.len()] + 12 * (k / intervals.len()) as i32;
            (i32::from(root) + semitones).clamp(12, 119) as u8
        })
    }

    /// The row `k` places above the bottom row plays `note_of(k)`; only the bottom row
    /// has steps.
    fn with_notes(note_of: impl Fn(usize) -> u8) -> Self {
        let rows = (0..ROWS)
            .map(|i| {
                let k = ROWS - 1 - i;
                let mut steps = [0; STEPS];
                if k == 0 {
                    for s in [0, 4, 8, 12] {
                        steps[s] = DEFAULT_VELOCITY;
                    }
                }
                Row {
                    note: note_of(k),
                    rate: Rate::N16,
                    length: 16,
                    velocity: DEFAULT_VELOCITY,
                    offset_pct: 0,
                    mute: false,
                    solo: false,
                    steps,
                }
            })
            .collect();
        Schrittmacher {
            phase: Phase::ClipStart,
            rows,
            mode: Mode::Pulse,
        }
    }

    /// Whether row `i` sounds: the soloed rows that are not muted if any row is
    /// soloed (mute wins inside a solo set), else the unmuted ones.
    pub(crate) fn row_is_audible(&self, i: usize) -> bool {
        let any_solo = self.rows.iter().any(|r| r.solo);
        self.rows
            .get(i)
            .is_some_and(|r| !r.mute && (r.solo || !any_solo))
    }

    fn audible_rows(&self) -> Vec<&Row> {
        (0..self.rows.len())
            .filter(|&i| self.row_is_audible(i))
            .map(|i| &self.rows[i])
            .collect()
    }

    /// The cycle in ticks: the lcm of the audible rows' lengths (a row with no
    /// on-step still counts), at most `CYCLE_CAP_BARS`; no audible row is one bar.
    pub(crate) fn cycle_ticks(&self, ts: TimeSignature) -> u32 {
        let bar = ts.bar_ticks(TICKS_PER_BEAT);
        let cap = (CYCLE_CAP_BARS * bar) as u64;
        let rows = self.audible_rows();
        if rows.is_empty() {
            return bar;
        }
        let mut cycle: u64 = 1;
        for row in rows {
            let len = row.row_cycle(ts) as u64;
            cycle = cycle / gcd(cycle, len) * len;
            if cycle >= cap {
                return cap as u32;
            }
        }
        cycle as u32
    }

    pub(crate) fn render(&self, ts: TimeSignature, next_note_id: &mut u64) -> Rendered {
        let cycle = self.cycle_ticks(ts);
        let mut all = Vec::new();
        for row in self.audible_rows() {
            let tile = row.render_tile(self.mode, ts);
            let row_cycle = row.row_cycle(ts);
            let mut base = 0;
            while base < cycle {
                for n in &tile {
                    let start = base + n.start;
                    if start < cycle {
                        all.push(TickNote {
                            start,
                            length: n.length.min(cycle - start),
                            ..*n
                        });
                    }
                }
                base += row_cycle;
            }
        }
        Rendered {
            notes: into_midi_notes(all, next_note_id),
            cycle_beats: ticks_to_beats(cycle),
        }
    }

    pub(crate) fn clear_all(&mut self) {
        for row in &mut self.rows {
            clear(&mut row.steps);
        }
    }

    pub(crate) fn invert_all(&mut self) {
        for row in &mut self.rows {
            invert(&mut row.steps, row.length, row.velocity);
        }
    }

    pub(crate) fn randomize_all(&mut self, rng: &mut XorShift64Star) {
        for row in &mut self.rows {
            randomize(&mut row.steps, row.length, row.velocity, rng);
        }
    }

    pub(crate) fn nudge_all(&mut self, dir: Nudge) {
        for row in &mut self.rows {
            nudge(&mut row.steps, row.length, dir);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Nudge {
    Left,
    Right,
}

fn used(length: u8) -> usize {
    (length as usize).clamp(1, STEPS)
}

/// Rotate the first `length` steps one place, wrapping.
pub(crate) fn nudge(steps: &mut [u8; STEPS], length: u8, dir: Nudge) {
    let part = &mut steps[..used(length)];
    match dir {
        Nudge::Left => part.rotate_left(1),
        Nudge::Right => part.rotate_right(1),
    }
}

/// The spacings the row menu's Fill entries offer: Fill n lights steps 1, 1 + n, 1 + 2n, ...
pub(crate) const FILL_SPACINGS: [u8; 4] = [2, 3, 4, 6];

/// Every `every`-th step from the first becomes `default`, every other one off (FL's "fill
/// each n steps": the row is replaced); steps past `length` are left.
pub(crate) fn fill(steps: &mut [u8; STEPS], length: u8, every: u8, default: u8) {
    let every = every.max(1) as usize;
    for (i, s) in steps[..used(length)].iter_mut().enumerate() {
        *s = if i % every == 0 { default } else { 0 };
    }
}

/// An off step becomes `default`, any note becomes off; steps past `length` are left.
pub(crate) fn invert(steps: &mut [u8; STEPS], length: u8, default: u8) {
    for s in &mut steps[..used(length)] {
        *s = if *s > 0 { 0 } else { default };
    }
}

pub(crate) fn clear(steps: &mut [u8; STEPS]) {
    *steps = [0; STEPS];
}

/// Bitwig's mix: 1/2 off, 3/8 `default`, 1/8 accent (127); steps past `length` are left.
pub(crate) fn randomize(
    steps: &mut [u8; STEPS],
    length: u8,
    default: u8,
    rng: &mut XorShift64Star,
) {
    for s in &mut steps[..used(length)] {
        let x = rng.next_f32();
        *s = if x < 0.5 {
            0
        } else if x < 0.875 {
            default
        } else {
            ACCENT_VELOCITY
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OFF: u8 = 0;
    const NORMAL: u8 = 100;
    const ACCENT: u8 = ACCENT_VELOCITY;

    type T = (u8, u32, u32, u8); // note, start tick, length ticks, velocity

    fn row(note: u8, rate: Rate, length: u8, on: &[usize]) -> Row {
        let mut steps = [OFF; STEPS];
        for &i in on {
            steps[i] = NORMAL;
        }
        Row {
            note,
            rate,
            length,
            velocity: 100,
            offset_pct: 0,
            mute: false,
            solo: false,
            steps,
        }
    }

    fn sw(rows: Vec<Row>, mode: Mode) -> Schrittmacher {
        Schrittmacher {
            phase: Phase::ClipStart,
            rows,
            mode,
        }
    }

    /// Rendered notes as ticks, plus the cycle in ticks.
    fn tuples(s: &Schrittmacher, bpb: u32) -> (Vec<T>, u32) {
        tuples_in(s, TimeSignature::new(bpb, 4))
    }

    /// `tuples` in any meter.
    fn tuples_in(s: &Schrittmacher, ts: TimeSignature) -> (Vec<T>, u32) {
        let mut id = 0;
        let r = s.render(ts, &mut id);
        let t = TICKS_PER_BEAT as f32;
        let notes = r
            .notes
            .iter()
            .map(|n| {
                (
                    n.note,
                    (n.start_beat * t).round() as u32,
                    (n.length_beats * t).round() as u32,
                    n.velocity,
                )
            })
            .collect();
        (notes, (r.cycle_beats * t).round() as u32)
    }

    #[test]
    fn same_parameters_twice_give_the_same_sequence() {
        let s = sw(vec![row(36, Rate::N16, 16, &[0, 3, 7])], Mode::Pulse);
        let (mut a, mut b) = (0, 1000);
        let (ra, rb) = (
            s.render(TimeSignature::COMMON, &mut a),
            s.render(TimeSignature::COMMON, &mut b),
        );
        let strip = |r: &Rendered| {
            r.notes
                .iter()
                .map(|n| (n.note, n.start_beat, n.length_beats, n.velocity))
                .collect::<Vec<_>>()
        };
        assert_eq!(strip(&ra), strip(&rb));
        assert_eq!(ra.cycle_beats, rb.cycle_beats);
    }

    #[test]
    fn pulse_sounds_for_half_a_step() {
        let s = sw(vec![row(40, Rate::N8, 4, &[0, 2])], Mode::Pulse);
        let (n, cycle) = tuples(&s, 4);
        assert_eq!(n, vec![(40, 0, 6, 100), (40, 24, 6, 100)]);
        assert_eq!(cycle, 48);
    }

    #[test]
    fn gate_merges_a_run_within_a_tile() {
        let s = sw(vec![row(40, Rate::N8, 8, &[1, 2, 3, 6])], Mode::Gate);
        let (n, _) = tuples(&s, 4);
        assert_eq!(n, vec![(40, 12, 36, 100), (40, 72, 12, 100)]);
    }

    #[test]
    fn gate_merge_takes_the_first_steps_velocity() {
        let mut r = row(40, Rate::N8, 4, &[0, 1]);
        r.steps[1] = ACCENT;
        let (n, _) = tuples(&sw(vec![r], Mode::Gate), 4);
        assert_eq!(n, vec![(40, 0, 24, 100)]);
    }

    #[test]
    fn gate_never_merges_across_the_tile_end() {
        // Steps 3 and 0 touch at the loop point; the tile ends there.
        let s = sw(vec![row(40, Rate::N8, 4, &[3, 0])], Mode::Gate);
        let (n, cycle) = tuples(&s, 4);
        assert_eq!(cycle, 48);
        assert_eq!(n, vec![(40, 0, 12, 100), (40, 36, 12, 100)]);
    }

    #[test]
    fn gate_of_a_whole_bank_is_one_note_per_tile() {
        let all: Vec<usize> = (0..4).collect();
        let s = sw(vec![row(40, Rate::N8, 4, &all)], Mode::Gate);
        assert_eq!(tuples(&s, 4).0, vec![(40, 0, 48, 100)]);
    }

    #[test]
    fn a_positive_offset_shifts_and_wraps() {
        let mut r = row(40, Rate::N4, 4, &[0, 3]);
        r.offset_pct = 50; // half a step = 12 ticks
        let (n, _) = tuples(&sw(vec![r], Mode::Pulse), 4);
        // Step 3 lands at 72 + 12 = 84, inside the 96-tick tile.
        assert_eq!(n, vec![(40, 12, 12, 100), (40, 84, 12, 100)]);
    }

    #[test]
    fn a_negative_offset_wraps_step_zero_to_the_end_and_stays_sorted() {
        let mut r = row(40, Rate::N4, 4, &[0, 1]);
        r.offset_pct = -50;
        let (n, _) = tuples(&sw(vec![r], Mode::Pulse), 4);
        // Step 0 lands at -12 -> 84; step 1 at 12.
        assert_eq!(n, vec![(40, 12, 12, 100), (40, 84, 12, 100)]);
    }

    #[test]
    fn a_full_negative_offset_moves_every_step_one_back() {
        let mut r = row(40, Rate::N4, 4, &[0, 2]);
        r.offset_pct = -100;
        let (n, _) = tuples(&sw(vec![r], Mode::Pulse), 4);
        assert_eq!(n, vec![(40, 24, 12, 100), (40, 72, 12, 100)]);
    }

    #[test]
    fn a_full_positive_offset_moves_every_step_one_on() {
        let mut r = row(40, Rate::N4, 4, &[3]);
        r.offset_pct = 100;
        let (n, _) = tuples(&sw(vec![r], Mode::Pulse), 4);
        assert_eq!(n, vec![(40, 0, 12, 100)]);
    }

    #[test]
    fn a_note_pushed_to_the_tile_end_is_cut_there() {
        let mut r = row(40, Rate::N4, 4, &[0]);
        r.offset_pct = -10; // lands 2 ticks before the end (trunc of -2.4)
        let (n, cycle) = tuples(&sw(vec![r], Mode::Gate), 4);
        assert_eq!(cycle, 96);
        assert_eq!(n, vec![(40, 94, 2, 100)]);
    }

    #[test]
    fn sixteen_and_twelve_sixteenths_give_a_twelve_beat_cycle() {
        let s = sw(
            vec![row(36, Rate::N16, 16, &[0]), row(37, Rate::N16, 12, &[0])],
            Mode::Pulse,
        );
        let (n, cycle) = tuples(&s, 4);
        assert_eq!(cycle, 12 * 24);
        // Row 2 restarts every 3 beats: 4 tiles; row 1 every 4 beats: 3 tiles.
        assert_eq!(n.iter().filter(|x| x.0 == 36).count(), 3);
        assert_eq!(n.iter().filter(|x| x.0 == 37).count(), 4);
        assert_eq!(
            n.iter()
                .filter(|x| x.0 == 37)
                .map(|x| x.1)
                .collect::<Vec<_>>(),
            [0, 72, 144, 216]
        );
    }

    #[test]
    fn the_cycle_is_capped_at_sixteen_bars_and_notes_are_cut_there() {
        // Coprime lengths 16, 15 and 13 quarter notes: an lcm of 3120 beats.
        let s = sw(
            vec![
                row(36, Rate::N4, 16, &[0]),
                row(37, Rate::N4, 15, &[14]),
                row(38, Rate::N4, 13, &[0]),
            ],
            Mode::Gate,
        );
        let (n, cycle) = tuples(&s, 4);
        assert_eq!(cycle, CYCLE_CAP_BARS * 4 * TICKS_PER_BEAT);
        assert!(n.iter().all(|x| x.1 + x.2 <= cycle));
        assert_eq!(n.iter().filter(|x| x.0 == 36).count(), 4);
    }

    #[test]
    fn mute_wins_inside_a_solo_set() {
        let mut a = row(36, Rate::N16, 16, &[0]);
        let mut b = row(37, Rate::N16, 16, &[0]);
        let mut c = row(38, Rate::N16, 16, &[0]);
        let d = row(39, Rate::N16, 16, &[0]);
        a.mute = true;
        a.solo = true;
        b.solo = true;
        c.mute = true;
        let (n, _) = tuples(&sw(vec![a, b, c, d], Mode::Pulse), 4);
        assert_eq!(n.iter().map(|x| x.0).collect::<Vec<_>>(), [37]);
    }

    #[test]
    fn a_solo_set_of_only_muted_rows_is_silent() {
        let mut a = row(36, Rate::N16, 16, &[0]);
        a.mute = true;
        a.solo = true;
        let b = row(37, Rate::N16, 16, &[0]);
        assert_eq!(tuples(&sw(vec![a, b], Mode::Pulse), 4), (vec![], 96));
    }

    #[test]
    fn muted_rows_are_silent_without_solo() {
        let a = row(36, Rate::N16, 16, &[0]);
        let mut b = row(37, Rate::N16, 16, &[0]);
        b.mute = true;
        let (n, _) = tuples(&sw(vec![a, b], Mode::Pulse), 4);
        assert_eq!(n.iter().map(|x| x.0).collect::<Vec<_>>(), [36]);
    }

    #[test]
    fn a_muted_row_does_not_lengthen_the_cycle() {
        let a = row(36, Rate::N16, 16, &[0]);
        let mut b = row(37, Rate::N16, 12, &[0]);
        b.mute = true;
        assert_eq!(tuples(&sw(vec![a, b], Mode::Pulse), 4).1, 4 * 24);
    }

    #[test]
    fn all_rows_muted_is_one_silent_bar() {
        let mut a = row(36, Rate::N16, 16, &[0]);
        a.mute = true;
        let s = sw(vec![a], Mode::Pulse);
        assert_eq!(tuples(&s, 4), (vec![], 96));
        assert_eq!(tuples(&s, 3), (vec![], 72));
        assert_eq!(tuples(&sw(vec![], Mode::Pulse), 4), (vec![], 96));
    }

    #[test]
    fn an_empty_audible_row_still_counts_toward_the_cycle() {
        let a = row(36, Rate::N16, 16, &[0]);
        let b = row(37, Rate::N16, 12, &[]);
        assert_eq!(tuples(&sw(vec![a, b], Mode::Pulse), 4).1, 12 * 24);
    }

    #[test]
    fn a_step_sounds_at_its_own_velocity() {
        let mut r = row(36, Rate::N16, 4, &[0]);
        r.steps[1] = 1;
        r.steps[2] = 64;
        r.steps[3] = 127;
        let (n, _) = tuples(&sw(vec![r], Mode::Pulse), 4);
        assert_eq!(n.iter().map(|x| x.3).collect::<Vec<_>>(), [100, 1, 64, 127]);
    }

    #[test]
    fn changing_the_default_velocity_leaves_the_steps_alone() {
        let mut r = row(36, Rate::N16, 4, &[0]);
        r.steps[1] = 30;
        r.velocity = 60;
        let (n, _) = tuples(&sw(vec![r], Mode::Pulse), 4);
        assert_eq!(n.iter().map(|x| x.3).collect::<Vec<_>>(), [100, 30]);
    }

    #[test]
    fn rate_bar_follows_beats_per_bar() {
        let s = sw(vec![row(36, Rate::Bar, 2, &[0, 1])], Mode::Gate);
        assert_eq!(tuples(&s, 4), (vec![(36, 0, 192, 100)], 192));
        assert_eq!(tuples(&s, 3), (vec![(36, 0, 144, 100)], 144));
        // A zero-beat bar clamps to one beat.
        assert_eq!(tuples(&s, 0), (vec![(36, 0, 48, 100)], 48));
    }

    #[test]
    fn rate_bar_and_the_empty_cycle_are_true_bars_in_eighth_meters() {
        let s = sw(vec![row(36, Rate::Bar, 2, &[0, 1])], Mode::Gate);
        // 6/8 is three quarters (72 ticks), 7/8 three and a half (84).
        let six_eight = TimeSignature::new(6, 8);
        let seven_eight = TimeSignature::new(7, 8);
        assert_eq!(tuples_in(&s, six_eight), (vec![(36, 0, 144, 100)], 144));
        assert_eq!(tuples_in(&s, seven_eight), (vec![(36, 0, 168, 100)], 168));
        assert_eq!(Rate::Bar.ticks(six_eight), 72);
        assert_eq!(Rate::Bar.ticks(seven_eight), 84);
        // Fixed rates do not move with the meter.
        assert_eq!(Rate::N8.ticks(six_eight), 12);
        let mut silent = row(36, Rate::N16, 16, &[0]);
        silent.mute = true;
        let s = sw(vec![silent], Mode::Pulse);
        assert_eq!(tuples_in(&s, six_eight), (vec![], 72));
        assert_eq!(tuples_in(&s, seven_eight), (vec![], 84));
        // The cap is sixteen true bars.
        let long = sw(
            vec![row(36, Rate::N4, 16, &[0]), row(37, Rate::N4, 15, &[0])],
            Mode::Gate,
        );
        assert_eq!(tuples_in(&long, seven_eight).1, CYCLE_CAP_BARS * 84);
    }

    #[test]
    fn rate_ticks_are_exact_and_labelled() {
        let ticks: Vec<u32> = Rate::ALL
            .iter()
            .map(|r| r.ticks(TimeSignature::new(4, 4)))
            .collect();
        assert_eq!(ticks, [3, 4, 6, 8, 12, 16, 24, 48, 96]);
        assert_eq!(Rate::N16T.label(), "1/16T");
        assert_eq!(Rate::Bar.ticks(TimeSignature::new(7, 4)), 168);
        assert_eq!(Rate::Bar.ticks(TimeSignature::new(0, 4)), 24);
    }

    #[test]
    fn steps_past_length_are_silent() {
        let s = sw(vec![row(36, Rate::N16, 2, &[0, 5])], Mode::Pulse);
        assert_eq!(tuples(&s, 4).0.len(), 1);
    }

    #[test]
    fn the_init_renders_four_kicks() {
        assert_eq!(Schrittmacher::init().phase, Phase::ClipStart);
        let (n, cycle) = tuples(&Schrittmacher::init(), 4);
        assert_eq!(cycle, 96);
        assert_eq!(
            n,
            vec![
                (36, 0, 3, 100),
                (36, 24, 3, 100),
                (36, 48, 3, 100),
                (36, 72, 3, 100)
            ]
        );
    }

    #[test]
    fn the_init_keeps_the_drum_kit_pads_bottom_up_with_the_kicks_on_the_bottom_row() {
        let s = Schrittmacher::init();
        let notes: Vec<u8> = s.rows.iter().map(|r| r.note).collect();
        assert_eq!(notes, [43, 42, 41, 40, 39, 38, 37, 36]);
        assert!(s.rows[ROWS - 1].steps.iter().filter(|&&v| v > 0).count() == 4);
        assert!(s.rows[..ROWS - 1]
            .iter()
            .all(|r| r.steps.iter().all(|&v| v == 0)));
    }

    #[test]
    fn init_for_stacks_the_scale_upward_from_the_root_on_the_bottom_row() {
        let s = Schrittmacher::init_for(50, KeyboardScale::NaturalMinor);
        let bottom_up: Vec<u8> = s.rows.iter().rev().map(|r| r.note).collect();
        assert_eq!(bottom_up, [50, 52, 53, 55, 57, 58, 60, 62]);
        assert_eq!(s.rows[ROWS - 1].steps[0], 100);
        assert_eq!(s.rows[ROWS - 1].steps[4], 100);
        assert!(s.rows[..ROWS - 1]
            .iter()
            .all(|r| r.steps.iter().all(|&v| v == 0)));
    }

    #[test]
    fn init_for_wraps_a_short_scale_into_the_next_octave_and_clamps_into_the_note_range() {
        let s = Schrittmacher::init_for(60, KeyboardScale::MajorPentatonic);
        let bottom_up: Vec<u8> = s.rows.iter().rev().map(|r| r.note).collect();
        assert_eq!(bottom_up, [60, 62, 64, 67, 69, 72, 74, 76]);
        let high = Schrittmacher::init_for(115, KeyboardScale::Major);
        assert!(high.rows.iter().all(|r| NOTE_RANGE.contains(&r.note)));
        assert_eq!(high.rows[0].note, 119);
        let low = Schrittmacher::init_for(3, KeyboardScale::Major);
        assert_eq!(low.rows[ROWS - 1].note, 12);
    }

    #[test]
    fn nudge_rotates_within_length_and_wraps() {
        let mut s = [OFF; STEPS];
        s[0] = NORMAL;
        s[1] = ACCENT;
        s[5] = NORMAL;
        nudge(&mut s, 4, Nudge::Left);
        assert_eq!(&s[..4], [ACCENT, OFF, OFF, NORMAL]);
        assert_eq!(s[5], NORMAL);
        nudge(&mut s, 4, Nudge::Right);
        assert_eq!(&s[..4], [NORMAL, ACCENT, OFF, OFF]);
    }

    #[test]
    fn fill_lights_every_nth_step_within_length_and_clears_the_rest() {
        let mut s = [ACCENT; STEPS];
        fill(&mut s, 12, 3, 90);
        assert_eq!(&s[..7], [90, OFF, OFF, 90, OFF, OFF, 90]);
        assert_eq!(s[9], 90);
        assert_eq!(&s[12..], [ACCENT; 4], "steps past the length are left");
        for every in FILL_SPACINGS {
            let mut s = [OFF; STEPS];
            fill(&mut s, 16, every, NORMAL);
            let lit: Vec<usize> = (0..STEPS).filter(|&i| s[i] > 0).collect();
            let expected: Vec<usize> = (0..STEPS).step_by(every as usize).collect();
            assert_eq!(lit, expected, "Fill {every}");
        }
    }

    #[test]
    fn invert_flips_within_length_only() {
        let mut s = [OFF; STEPS];
        s[0] = NORMAL;
        s[1] = ACCENT;
        invert(&mut s, 3, 90);
        assert_eq!(&s[..4], [OFF, OFF, 90, OFF]);
    }

    #[test]
    fn clear_empties_every_step() {
        let mut s = [ACCENT; STEPS];
        clear(&mut s);
        assert_eq!(s, [OFF; STEPS]);
    }

    #[test]
    fn randomize_is_pinned_by_its_seed() {
        let draw = |seed| {
            let mut s = [OFF; STEPS];
            randomize(&mut s, 16, NORMAL, &mut XorShift64Star::new(seed));
            s
        };
        assert_eq!(draw(5), draw(5));
        assert_ne!(draw(5), draw(6));
    }

    #[test]
    fn randomize_keeps_bitwigs_ratios() {
        let mut rng = XorShift64Star::new(99);
        let mut count = [0u32; 3];
        for _ in 0..625 {
            let mut s = [OFF; STEPS];
            randomize(&mut s, 16, NORMAL, &mut rng);
            for st in s {
                let bucket = match st {
                    OFF => 0,
                    NORMAL => 1,
                    ACCENT => 2,
                    other => panic!("a velocity outside the three: {other}"),
                };
                count[bucket] += 1;
            }
        }
        let total = 10_000.0;
        let frac = |i: usize| count[i] as f32 / total;
        assert!((frac(0) - 0.5).abs() < 0.03, "{count:?}");
        assert!((frac(1) - 0.375).abs() < 0.03, "{count:?}");
        assert!((frac(2) - 0.125).abs() < 0.03, "{count:?}");
    }

    #[test]
    fn randomize_leaves_steps_past_length() {
        let mut s = [ACCENT; STEPS];
        randomize(&mut s, 4, NORMAL, &mut XorShift64Star::new(1));
        assert!(s[4..].iter().all(|&x| x == ACCENT));
    }

    #[test]
    fn the_all_lanes_actions_map_over_every_row() {
        let mut s = Schrittmacher::init();
        s.invert_all();
        assert!(s.rows[7].steps[0] == OFF && s.rows[7].steps[1] == NORMAL);
        assert!(s.rows[0].steps.iter().all(|&x| x == NORMAL));
        s.clear_all();
        assert!(s.rows.iter().all(|r| r.steps == [OFF; STEPS]));
        s.randomize_all(&mut XorShift64Star::new(3));
        assert!(s.rows.iter().all(|r| r.steps.iter().any(|&x| x > 0)));
        let before = s.rows.clone();
        s.nudge_all(Nudge::Left);
        s.nudge_all(Nudge::Right);
        assert_eq!(s.rows, before);
    }
}
