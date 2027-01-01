//! The Slim Groovebox's pattern: up to 16 rows, row i playing the Drum Kit's pad i on
//! whatever key that pad sits (36 + i on a fresh kit; an imported SFZ kit keeps its own
//! keys), in four slots (A..D) of which one is selected. A slot holds what configures the
//! steps (per row: note length, offset, default velocity, and each step's velocity, pitch
//! and pan); the plugin-wide Length and the row count are shared by every slot. Every step
//! is a sixteenth. `render` is a pure function of the pattern, the meter and which rows'
//! pads are in Run mode, as the Schrittmacher's is: the pattern is exactly Length
//! sixteenths long and nothing sounds past the end. See `plans/20261025.SlimGroovebox.md`,
//! section 8.4.

use super::steps::{StepRow, PAN_STEPS};
use super::{ticks_to_beats, Rendered, TICKS_PER_BEAT};
use crate::midi_clip::{MidiNote, NoteExpressionKind};
use crate::time_signature::TimeSignature;

pub(crate) const MAX_ROWS: usize = 16;
pub(crate) const MAX_STEPS: usize = 32;
pub(crate) const MIN_STEPS: usize = 3;
pub(crate) const SLOTS: usize = 4;
pub(crate) const SLOT_NAMES: [&str; SLOTS] = ["A", "B", "C", "D"];
/// Row 0's pad's key on a fresh kit: the Drum Kit's pad 1 (`plugins/slimphonic_drumkit`,
/// `FIRST_PAD_NOTE`).
pub(crate) const FIRST_PAD_NOTE: u8 = 36;

const DEFAULT_VELOCITY: u8 = 100;
/// Length counts sixteenths, whatever a row's own step duration.
const SIXTEENTH_TICKS: u32 = TICKS_PER_BEAT / 4;

/// One row of one slot.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct GrooveRow {
    /// In steps of the row's own duration, at least 1. A Run pad writes half a step instead.
    pub(crate) note_length: u8,
    /// A share of one step, 0..=100, always later.
    pub(crate) offset_pct: i8,
    /// The row's velocity: a step at the normal level plays at it, every other level in
    /// proportion (`steps::played_velocity`).
    pub(crate) velocity: u8,
    /// Each step's level, 0 = off (`steps::NORMAL_LEVEL`, `steps::ACCENT_LEVEL`).
    pub(crate) steps: [u8; MAX_STEPS],
    /// Semitones, ±`steps::PITCH_RANGE`.
    pub(crate) pitch: [i8; MAX_STEPS],
    /// 5 % steps, ±`steps::PAN_STEPS`.
    pub(crate) pan: [i8; MAX_STEPS],
}

impl Default for GrooveRow {
    fn default() -> Self {
        Self {
            note_length: 1,
            offset_pct: 0,
            velocity: DEFAULT_VELOCITY,
            steps: [0; MAX_STEPS],
            pitch: [0; MAX_STEPS],
            pan: [0; MAX_STEPS],
        }
    }
}

impl GrooveRow {
    /// The row's lanes for a row operation (`midi_generator::steps`).
    pub(crate) fn lanes(&mut self) -> StepRow<'_> {
        StepRow {
            velocity: &mut self.steps,
            pitch: Some(&mut self.pitch),
            pan: Some(&mut self.pan),
        }
    }
}

/// One slot: every row's step configuration.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Pattern {
    pub(crate) rows: Vec<GrooveRow>,
}

impl Default for Pattern {
    fn default() -> Self {
        Self {
            rows: vec![GrooveRow::default(); MAX_ROWS],
        }
    }
}

impl Pattern {
    pub(crate) fn is_empty(&self) -> bool {
        self.rows.iter().all(|r| r.steps.iter().all(|&v| v == 0))
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Groovebox {
    /// Steps, in sixteenths: one of `length_choices` for the meter.
    pub(crate) length: u8,
    /// Rows shown and played, 1..=`MAX_ROWS`.
    pub(crate) rows: u8,
    pub(crate) slots: [Pattern; SLOTS],
    pub(crate) selected: usize,
    /// The baked clip's name; empty means the track's name.
    pub(crate) name: String,
}

impl Groovebox {
    /// One row, one bar, slot A.
    pub(crate) fn new(ts: TimeSignature) -> Self {
        Self {
            length: default_length(ts),
            rows: 1,
            slots: Default::default(),
            selected: 0,
            name: String::new(),
        }
    }

    /// The baked clip's name as the panel shows it: the track's while the pattern has none.
    pub(crate) fn shown_name<'a>(&'a self, track_name: &'a str) -> &'a str {
        match self.name.as_str() {
            "" => track_name,
            named => named,
        }
    }

    pub(crate) fn pattern(&self) -> &Pattern {
        &self.slots[self.selected.min(SLOTS - 1)]
    }

    pub(crate) fn pattern_mut(&mut self) -> &mut Pattern {
        &mut self.slots[self.selected.min(SLOTS - 1)]
    }

    pub(crate) fn row_count(&self) -> usize {
        usize::from(self.rows).clamp(1, MAX_ROWS)
    }

    /// The pattern's span in ticks: exactly Length sixteenths.
    pub(crate) fn pattern_ticks(&self) -> u32 {
        u32::from(self.length).max(MIN_STEPS as u32) * SIXTEENTH_TICKS
    }

    /// Adds a row at the bottom; false at `MAX_ROWS`.
    pub(crate) fn add_row(&mut self) -> bool {
        if self.row_count() >= MAX_ROWS {
            return false;
        }
        self.rows = self.row_count() as u8 + 1;
        true
    }

    /// Removes the last row and clears what every slot held for it; false at one row.
    pub(crate) fn remove_last_row(&mut self) -> bool {
        let count = self.row_count();
        if count <= 1 {
            return false;
        }
        for slot in &mut self.slots {
            slot.rows[count - 1] = GrooveRow::default();
        }
        self.rows = count as u8 - 1;
        true
    }

    /// Keeps Length on the meter's list, moving it to the nearest allowed value.
    pub(crate) fn fit_length_to(&mut self, ts: TimeSignature) {
        self.length = nearest_length(ts, self.length);
    }

    /// The selected slot's notes for one pass of the pattern. `run[i]` is whether row i's
    /// pad plays its sample to the end (Run), so its notes are written half a step long;
    /// `keys[i]` is the key row i's pad sits on.
    pub(crate) fn render(
        &self,
        run: &[bool; MAX_ROWS],
        keys: &[u8; MAX_ROWS],
        next_note_id: &mut u64,
    ) -> Rendered {
        let span = self.pattern_ticks();
        let length = usize::from(self.length).clamp(MIN_STEPS, MAX_STEPS);
        let mut notes: Vec<(u32, MidiNote)> = Vec::new();
        for (i, row) in self
            .pattern()
            .rows
            .iter()
            .take(self.row_count())
            .enumerate()
        {
            for (start, len, k) in row_notes(row, length, span, run[i]) {
                let mut note = MidiNote {
                    id: 0,
                    note: keys[i],
                    start_beat: ticks_to_beats(start),
                    length_beats: ticks_to_beats(len),
                    velocity: super::steps::played_velocity(row.steps[k], row.velocity),
                    release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                    expressions: Vec::new(),
                };
                note.set_expression(NoteExpressionKind::Tuning, f32::from(row.pitch[k]));
                note.set_expression(
                    NoteExpressionKind::Pan,
                    f32::from(row.pan[k]) / f32::from(PAN_STEPS),
                );
                notes.push((start, note));
            }
        }
        notes.sort_by_key(|(start, n)| (*start, n.note));
        let notes = notes
            .into_iter()
            .map(|(_, mut n)| {
                n.id = *next_note_id;
                *next_note_id += 1;
                n
            })
            .collect();
        Rendered {
            notes,
            cycle_beats: ticks_to_beats(span),
        }
    }
}

/// One row's notes as (start, length, step index) in ticks: step k lands at k sixteenths
/// plus the offset (a full offset puts the last step at the pattern's end, which wraps to
/// its start), and every note ends at the next one of its row or at `span`, whichever is first.
fn row_notes(row: &GrooveRow, length: usize, span: u32, run: bool) -> Vec<(u32, u32, usize)> {
    let step = SIXTEENTH_TICKS;
    let offset = u32::from(row.offset_pct.clamp(0, 100) as u8) * step / 100;
    let mut starts: Vec<(u32, usize)> = (0..length)
        .filter(|&k| row.steps[k] > 0)
        .map(|k| {
            let at = (k as u32 * step + offset) % span;
            (at, k)
        })
        .collect();
    starts.sort_unstable();
    let wanted = if run {
        (step / 2).max(1)
    } else {
        u32::from(row.note_length.max(1)) * step
    };
    (0..starts.len())
        .map(|j| {
            let (start, k) = starts[j];
            let next = starts.get(j + 1).map_or(span, |&(s, _)| s.min(span));
            (
                start,
                (start + wanted).min(next).saturating_sub(start).max(1),
                k,
            )
        })
        .collect()
}

/// A bar of the meter in sixteenths.
fn bar_sixteenths(ts: TimeSignature) -> u32 {
    (ts.bar_ticks(TICKS_PER_BEAT) / SIXTEENTH_TICKS).max(1)
}

/// The Lengths a meter offers: the whole values from 3 to 32 among a quarter, a half, three
/// quarters, one, one and a half and two bars of sixteenths (4/4: 4, 8, 12, 16, 24, 32).
pub(crate) fn length_choices(ts: TimeSignature) -> Vec<u8> {
    let bar = bar_sixteenths(ts);
    let mut out: Vec<u8> = [(1, 4), (1, 2), (3, 4), (1, 1), (3, 2), (2, 1)]
        .iter()
        .filter(|&&(num, den)| (bar * num).is_multiple_of(den))
        .map(|&(num, den)| bar * num / den)
        .filter(|&v| (MIN_STEPS as u32..=MAX_STEPS as u32).contains(&v))
        .map(|v| v as u8)
        .collect();
    out.dedup();
    if out.is_empty() {
        out.push(bar.clamp(MIN_STEPS as u32, MAX_STEPS as u32) as u8);
    }
    out
}

/// One bar, or the nearest allowed value to it.
pub(crate) fn default_length(ts: TimeSignature) -> u8 {
    nearest_length(ts, bar_sixteenths(ts).min(u32::from(u8::MAX)) as u8)
}

/// The allowed Length closest to `length` (the shorter one on a tie).
pub(crate) fn nearest_length(ts: TimeSignature, length: u8) -> u8 {
    length_choices(ts)
        .into_iter()
        .min_by_key(|&v| (v.abs_diff(length), v))
        .unwrap_or(16)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMON: TimeSignature = TimeSignature::COMMON;
    const WALK: [bool; MAX_ROWS] = [false; MAX_ROWS];
    /// Each row's pad key on a fresh kit.
    const FRESH_KIT_KEYS: [u8; MAX_ROWS] = {
        let mut keys = [0; MAX_ROWS];
        let mut i = 0;
        while i < MAX_ROWS {
            keys[i] = FIRST_PAD_NOTE + i as u8;
            i += 1;
        }
        keys
    };

    fn gb(length: u8, rows: u8) -> Groovebox {
        let mut g = Groovebox::new(COMMON);
        g.length = length;
        g.rows = rows;
        g
    }

    /// (note, start tick, length ticks, velocity) of one render.
    fn ticks(g: &Groovebox, run: &[bool; MAX_ROWS]) -> Vec<(u8, u32, u32, u8)> {
        let to_ticks = |b: f32| (b * TICKS_PER_BEAT as f32).round() as u32;
        g.render(run, &FRESH_KIT_KEYS, &mut 1)
            .notes
            .iter()
            .map(|n| {
                (
                    n.note,
                    to_ticks(n.start_beat),
                    to_ticks(n.length_beats),
                    n.velocity,
                )
            })
            .collect()
    }

    #[test]
    fn the_length_list_follows_the_meter() {
        let ts = TimeSignature::new;
        assert_eq!(length_choices(ts(4, 4)), [4, 8, 12, 16, 24, 32]);
        assert_eq!(length_choices(ts(3, 4)), [3, 6, 9, 12, 18, 24]);
        assert_eq!(length_choices(ts(6, 8)), [3, 6, 9, 12, 18, 24]);
        assert_eq!(length_choices(ts(7, 8)), [7, 14, 21, 28]);
        assert_eq!(length_choices(ts(5, 4)), [5, 10, 15, 20, 30]);
        assert_eq!(length_choices(ts(2, 4)), [4, 6, 8, 12, 16]);
        assert_eq!(length_choices(ts(12, 8)), [6, 12, 18, 24]);
        assert_eq!(default_length(ts(4, 4)), 16);
        assert_eq!(default_length(ts(3, 4)), 12);
        assert_eq!(default_length(ts(7, 8)), 14);
        assert_eq!(default_length(ts(12, 8)), 24);
    }

    #[test]
    fn a_meter_change_moves_length_to_the_nearest_allowed_value() {
        let mut g = gb(16, 1);
        g.fit_length_to(TimeSignature::new(3, 4));
        assert_eq!(g.length, 18, "16 lies between 12 and 18, nearer 18");
        g.fit_length_to(TimeSignature::new(7, 8));
        assert_eq!(g.length, 21);
        g.length = 32;
        g.fit_length_to(TimeSignature::new(3, 4));
        assert_eq!(g.length, 24);
    }

    #[test]
    fn the_pattern_is_exactly_length_sixteenths_long() {
        for length in [3u8, 12, 16, 32] {
            let g = gb(length, 1);
            let rendered = g.render(&WALK, &FRESH_KIT_KEYS, &mut 1);
            assert_eq!(rendered.cycle_beats, f32::from(length) / 4.0);
        }
    }

    #[test]
    fn row_i_plays_pad_i_and_rows_past_the_count_are_silent() {
        let mut g = gb(16, 2);
        for row in &mut g.pattern_mut().rows {
            row.steps[0] = 100;
        }
        let notes = ticks(&g, &WALK);
        assert_eq!(notes.iter().map(|n| n.0).collect::<Vec<_>>(), [36, 37]);
    }

    /// Row i plays pad i where the kit put it: an SFZ kit's pad 1 on key 26 is row 0.
    #[test]
    fn each_row_plays_on_its_pads_own_key() {
        let mut g = gb(16, 3);
        for row in &mut g.pattern_mut().rows[..3] {
            row.steps[0] = 100;
        }
        let mut keys = FRESH_KIT_KEYS;
        keys[..3].copy_from_slice(&[26, 42, 38]);
        let notes = g.render(&WALK, &keys, &mut 1).notes;
        let mut played: Vec<u8> = notes.iter().map(|n| n.note).collect();
        played.sort();
        assert_eq!(played, [26, 38, 42]);
    }

    #[test]
    fn a_step_is_a_sixteenth_at_its_velocity_and_note_length() {
        let mut g = gb(16, 1);
        let row = &mut g.pattern_mut().rows[0];
        row.steps[0] = 100;
        row.steps[4] = 127;
        row.note_length = 2;
        assert_eq!(ticks(&g, &WALK), [(36, 0, 12, 100), (36, 24, 12, 127)]);
    }

    #[test]
    fn run_writes_half_a_step() {
        let mut g = gb(16, 1);
        g.pattern_mut().rows[0].steps[2] = 100;
        g.pattern_mut().rows[0].note_length = 4;
        let mut run = WALK;
        run[0] = true;
        assert_eq!(ticks(&g, &run), [(36, 12, 3, 100)]);
    }

    #[test]
    fn a_long_note_is_clipped_at_the_next_hit_of_its_row() {
        let mut g = gb(16, 2);
        let row = &mut g.pattern_mut().rows[0];
        row.steps[0] = 100;
        row.steps[1] = 100;
        row.note_length = 8;
        // Row 1's hit does not clip row 0's note: only a note of its own row does.
        g.pattern_mut().rows[1].steps[0] = 90;
        let notes = ticks(&g, &WALK);
        assert_eq!(notes[0], (36, 0, 6, 100));
        assert_eq!(
            notes[2],
            (36, 6, 48, 100),
            "all 8 steps: the row has no later hit"
        );
    }

    #[test]
    fn nothing_rings_past_the_pattern_end() {
        let mut g = gb(16, 1);
        let row = &mut g.pattern_mut().rows[0];
        row.steps[15] = 100;
        row.note_length = 4;
        assert_eq!(ticks(&g, &WALK), [(36, 90, 6, 100)]);
    }

    #[test]
    fn an_offset_pushes_the_row_later_by_a_share_of_a_step() {
        let mut g = gb(16, 1);
        let row = &mut g.pattern_mut().rows[0];
        row.steps[0] = 100;
        row.offset_pct = 50;
        assert_eq!(ticks(&g, &WALK), [(36, 3, 6, 100)]);
        // A full offset puts the last step at the pattern's end, which wraps to its start.
        let row = &mut g.pattern_mut().rows[0];
        (row.steps[0], row.steps[15], row.offset_pct) = (0, 100, 100);
        assert_eq!(ticks(&g, &WALK), [(36, 0, 6, 100)]);
    }

    #[test]
    fn pitch_and_pan_become_the_notes_expressions() {
        let mut g = gb(16, 1);
        let row = &mut g.pattern_mut().rows[0];
        row.steps[0] = 100;
        row.pitch[0] = 3;
        row.pan[0] = -10;
        row.steps[1] = 100;
        let notes = g.render(&WALK, &FRESH_KIT_KEYS, &mut 1).notes;
        assert_eq!(notes[0].expression(NoteExpressionKind::Tuning), 3.0);
        assert_eq!(notes[0].expression(NoteExpressionKind::Pan), -0.5);
        assert!(
            notes[1].expressions.is_empty(),
            "a neutral step stores none"
        );
    }

    #[test]
    fn each_slot_holds_its_own_steps_and_length_stays_shared() {
        let mut g = gb(12, 1);
        g.slots[0].rows[0].steps[0] = 100;
        g.slots[1].rows[0].steps[3] = 100;
        assert_eq!(ticks(&g, &WALK)[0].1, 0);
        g.selected = 1;
        assert_eq!(ticks(&g, &WALK)[0].1, 18);
        assert_eq!(g.render(&WALK, &FRESH_KIT_KEYS, &mut 1).cycle_beats, 3.0);
        assert!(g.slots[2].is_empty());
    }

    #[test]
    fn rows_are_added_up_to_sixteen_and_only_the_last_is_removed() {
        let mut g = gb(16, 1);
        assert!(!g.remove_last_row(), "never below one row");
        for _ in 1..MAX_ROWS {
            assert!(g.add_row());
        }
        assert!(!g.add_row());
        for slot in &mut g.slots {
            slot.rows[MAX_ROWS - 1].steps[0] = 100;
        }
        assert!(g.remove_last_row());
        assert_eq!(g.row_count(), MAX_ROWS - 1);
        assert!(g
            .slots
            .iter()
            .all(|s| s.rows[MAX_ROWS - 1] == GrooveRow::default()));
    }

    #[test]
    fn note_ids_count_up_from_the_given_one() {
        let mut g = gb(16, 1);
        g.pattern_mut().rows[0].steps[0] = 100;
        g.pattern_mut().rows[0].steps[8] = 100;
        let mut next = 40;
        let notes = g.render(&WALK, &FRESH_KIT_KEYS, &mut next).notes;
        assert_eq!(notes.iter().map(|n| n.id).collect::<Vec<_>>(), [40, 41]);
        assert_eq!(next, 42);
    }
}
