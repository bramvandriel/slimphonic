//! How a MIDI clip's written notes are played: the clip's performance settings (a master
//! switch, a seed, and one block per section) and whether its notes go through the track's
//! MIDI effects. Pure data: the piano roll's pane edits it, `project.rs` saves it, and every
//! carrier of a clip's content (`MidiClip::expansion_key`, `snapshot_clone`, the app undo's
//! clip snapshot, the piano roll's `UndoSnapshot`, `clone_midi_clip_with`) takes it whole,
//! so a new section touches only this file and the project mapping.

use crate::midi_clip::{ContentSegment, ExpandedNote, MidiNote, NoteExpressionKind};
use std::hash::{Hash, Hasher};
use std::ops::RangeInclusive;

#[cfg(test)]
mod tests;

/// Velocity's Range: the factor on a note's distance from the centre (0 equalises, 2 doubles).
pub(crate) const VELOCITY_RANGE: RangeInclusive<f32> = 0.0..=2.0;
pub(crate) const VELOCITY_RANGE_DEFAULT: f32 = 1.0;
/// Velocity's Offset, added after the Range.
pub(crate) const VELOCITY_OFFSET: RangeInclusive<i8> = -64..=64;
/// A stored centre is a velocity a note can have.
pub(crate) const VELOCITY_CENTRE: RangeInclusive<u8> = 1..=127;

/// Humanize's amounts, each "either way" (a note moves up to the amount in both directions).
/// Timing: % of the 1/4 step ([`QUARTER_STEP`]).
pub(crate) const HUMANIZE_TIMING: RangeInclusive<u8> = 0..=25;
/// Length: % of the note's length.
pub(crate) const HUMANIZE_LENGTH: RangeInclusive<u8> = 0..=25;
/// Velocity, in velocity steps.
pub(crate) const HUMANIZE_VELOCITY: RangeInclusive<u8> = 0..=30;
/// Release velocity, in velocity steps.
pub(crate) const HUMANIZE_RELEASE_VELOCITY: RangeInclusive<u8> = 0..=30;
/// Pan: % of the way to a side (the expression's -1..1).
pub(crate) const HUMANIZE_PAN: RangeInclusive<u8> = 0..=50;
/// Tuning, in cents.
pub(crate) const HUMANIZE_TUNING: RangeInclusive<u8> = 0..=20;

/// The 1/4 step every timing amount is a percentage of, in beats.
pub(crate) const QUARTER_STEP: f32 = 0.25;
/// The shortest a note a section moved or shortened may become, in beats (1/64 beat).
pub(crate) const MIN_NOTE_BEATS: f32 = 1.0 / 64.0;

/// A clip's performance settings. A new clip's are all off ([`Performance::new`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Performance {
    /// The master switch: off, the clip plays as written whatever the sections say.
    pub(crate) enabled: bool,
    /// Every random draw of the clip derives from it; kept by a copy, so the copy plays alike.
    pub(crate) seed: u64,
    /// Each loop pass draws anew instead of repeating the first.
    pub(crate) vary_per_pass: bool,
    pub(crate) humanize: Humanize,
    pub(crate) velocity: Velocity,
}

/// Humanize: small seeded changes to each note, every amount within its `HUMANIZE_*` range
/// (all 0 by default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Humanize {
    pub(crate) enabled: bool,
    pub(crate) timing: u8,
    pub(crate) length: u8,
    pub(crate) velocity: u8,
    pub(crate) release_velocity: u8,
    pub(crate) pan: u8,
    pub(crate) tuning: u8,
}

impl Humanize {
    /// No amount would move anything.
    fn is_neutral(&self) -> bool {
        let Self {
            enabled,
            timing,
            length,
            velocity,
            release_velocity,
            pan,
            tuning,
        } = *self;
        !enabled || [timing, length, velocity, release_velocity, pan, tuning] == [0; 6]
    }
}

/// Velocity: new = centre + (v - centre) x range + offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Velocity {
    pub(crate) enabled: bool,
    /// Within [`VELOCITY_RANGE`].
    pub(crate) range: f32,
    /// Within [`VELOCITY_OFFSET`].
    pub(crate) offset: i8,
    /// `None`: the average velocity of the clip's written notes. `Some` only on a printed
    /// copy, which keeps its original's centre though Chance removed notes.
    pub(crate) centre: Option<u8>,
}

impl Default for Velocity {
    fn default() -> Self {
        Self {
            enabled: false,
            range: VELOCITY_RANGE_DEFAULT,
            offset: 0,
            centre: None,
        }
    }
}

impl Velocity {
    fn hash_into(&self, hasher: &mut impl Hasher) {
        let Self {
            enabled,
            range,
            offset,
            centre,
        } = self;
        (enabled, range.to_bits(), offset, centre).hash(hasher);
    }
}

impl Performance {
    /// Every section off; the seed mixed from the clip's id, so two clips never vary alike.
    pub(crate) fn new(clip_id: u64) -> Self {
        Self {
            enabled: false,
            seed: xorshift::mix(clip_id),
            vary_per_pass: false,
            humanize: Humanize::default(),
            velocity: Velocity::default(),
        }
    }

    /// No note would change: the master switch is off, or every section is.
    pub(crate) fn is_neutral(&self) -> bool {
        !self.enabled || (!self.velocity.enabled && self.humanize.is_neutral())
    }

    /// Streams every value into `hasher`, floats by their bits. Destructured, so a new
    /// field must be named here.
    pub(crate) fn hash_into(&self, hasher: &mut impl Hasher) {
        let Self {
            enabled,
            seed,
            vary_per_pass,
            humanize,
            velocity,
        } = self;
        (enabled, seed, vary_per_pass, humanize).hash(hasher);
        velocity.hash_into(hasher);
    }
}

/// The notes `expanded` (one placement's [`crate::midi_clip::expand_notes`] of `written`
/// over `segments`, its [`crate::midi_clip::content_segments`], in a window of `window_len`
/// beats) play under `performance`: each section in the plan's fixed order, a section
/// switched off passing its input through. Pure, so a clip placed twice performs alike.
pub(crate) fn perform(
    expanded: Vec<ExpandedNote>,
    written: &[MidiNote],
    segments: &[ContentSegment],
    window_len: f32,
    performance: &Performance,
) -> Vec<ExpandedNote> {
    if !performance.enabled {
        return expanded;
    }
    let dice = Dice::new(written, performance);
    let edges = Edges {
        segments,
        window_len,
    };
    let expanded = humanize(expanded, &dice, &edges, &performance.humanize);
    velocity(expanded, written, &performance.velocity)
}

/// How one written note first plays (`played_notes` in `main.rs`): what the piano roll's
/// played view draws in place of the written values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PlayedNote {
    /// In content beats.
    pub(crate) start: f32,
    pub(crate) length: f32,
    pub(crate) velocity: u8,
    /// The values at the note's start, as `ExpressionValues`.
    pub(crate) pan: Option<f32>,
    pub(crate) tuning: Option<f32>,
}

/// Each written note's [`PlayedNote`], by note id; a note that does not play has none.
pub(crate) type PlayedNotes = std::collections::HashMap<u64, PlayedNote>;

/// One random quantity a section draws: a note's draws of different kinds are independent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Draw {
    Timing,
    Length,
    Velocity,
    ReleaseVelocity,
    Pan,
    Tuning,
}

/// The clip's seeded randomness. A note's draws key on its content, not its id (ids are
/// renumbered on every load): its pitch, its start on the `.mid`'s tick grid and its rank
/// among the written notes with that pitch and tick in [`crate::midi_file::order_key`]
/// order. So save and reopen, a copy and a Print draw alike, and moving or re-pitching a
/// note rerolls that note alone.
struct Dice {
    seed: u64,
    vary_per_pass: bool,
    /// `(pitch, start tick, rank)` per written note, indexed as `written`.
    keys: Vec<[u64; 3]>,
}

impl Dice {
    fn new(written: &[MidiNote], performance: &Performance) -> Self {
        let order: Vec<_> = written
            .iter()
            .map(crate::midi_file::clip_note_order_key)
            .collect();
        let mut sorted: Vec<usize> = (0..written.len()).collect();
        // Stable: notes alike in every saved value keep their written order.
        sorted.sort_by_key(|&i| order[i]);
        let mut keys = vec![[0; 3]; written.len()];
        let mut rank = 0u64;
        for (k, &i) in sorted.iter().enumerate() {
            let (tick, pitch) = (order[i].0, order[i].1);
            let same_as_previous = k > 0 && {
                let p = order[sorted[k - 1]];
                (p.0, p.1) == (tick, pitch)
            };
            rank = if same_as_previous { rank + 1 } else { 0 };
            keys[i] = [u64::from(pitch), u64::from(tick), rank];
        }
        Self {
            seed: performance.seed,
            vary_per_pass: performance.vary_per_pass,
            keys,
        }
    }

    /// `n`'s draw of `kind`, in [-1, 1): the same for the same note, pass (with Vary per
    /// pass on; every pass draws as the first with it off), kind and `step`.
    fn value(&self, n: &ExpandedNote, kind: Draw, step: u32) -> f32 {
        let [pitch, tick, rank] =
            self.keys
                .get(n.source)
                .copied()
                .unwrap_or([u64::from(n.note), 0, 0]);
        let pass = if self.vary_per_pass { n.pass } else { 0 };
        let bits = xorshift::seed(&[
            self.seed,
            pitch,
            tick,
            rank,
            u64::from(pass),
            kind as u64,
            u64::from(step),
        ]);
        // The top 24 bits, exact in an f32: [0, 2) less 1.
        (bits >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }
}

/// Where a placement's notes may go: each pass's stretch and the window.
struct Edges<'a> {
    segments: &'a [ContentSegment],
    window_len: f32,
}

impl Edges<'_> {
    /// Moves `n` to start at `offset` beats into the placement, keeping its length: a start
    /// before the placement's start lands on it, the note is cut at the end of the pass it
    /// was written in and at the window's end, and it is never shorter than
    /// [`MIN_NOTE_BEATS`]. Every section that moves a note goes through here.
    fn place(&self, n: &mut ExpandedNote, offset: f32) {
        // The pass is found by where the note was, so a pass number shifted by a first pass
        // (a clip played alone) still finds its stretch.
        let pass_end = self
            .segments
            .iter()
            .map(|s| s.offset)
            .find(|&o| o > n.offset)
            .unwrap_or(self.window_len)
            .min(self.window_len);
        let start = offset.clamp(0.0, (pass_end - MIN_NOTE_BEATS).max(0.0));
        n.offset = start;
        n.length_beats = n.length_beats.min(pass_end - start).max(MIN_NOTE_BEATS);
    }
}

/// Humanize: each amount moves every note by its own draw times the amount, either way.
/// Timing shifts the start, Length scales the length (both kept within the edges), Velocity
/// and Release velocity add (kept to 1..=127 and 0..=127), Pan and Tuning shift the start
/// value and every curve point of that expression.
fn humanize(
    mut expanded: Vec<ExpandedNote>,
    dice: &Dice,
    edges: &Edges<'_>,
    section: &Humanize,
) -> Vec<ExpandedNote> {
    if section.is_neutral() {
        return expanded;
    }
    let amount = |a: u8| f32::from(a);
    for n in &mut expanded {
        if section.timing > 0 || section.length > 0 {
            let shift =
                dice.value(n, Draw::Timing, 0) * amount(section.timing) / 100.0 * QUARTER_STEP;
            let scale = 1.0 + dice.value(n, Draw::Length, 0) * amount(section.length) / 100.0;
            n.length_beats *= scale;
            let to = n.offset + shift;
            edges.place(n, to);
        }
        if section.velocity > 0 {
            let moved = f32::from(n.velocity)
                + (dice.value(n, Draw::Velocity, 0) * amount(section.velocity)).round();
            n.velocity = moved.clamp(1.0, 127.0) as u8;
        }
        if section.release_velocity > 0 {
            let moved = f32::from(n.release_velocity)
                + (dice.value(n, Draw::ReleaseVelocity, 0) * amount(section.release_velocity))
                    .round();
            n.release_velocity = moved.clamp(0.0, 127.0) as u8;
        }
        if section.pan > 0 {
            // Pan's expression runs -1..1, so 100 % is a whole side.
            let shift = dice.value(n, Draw::Pan, 0) * amount(section.pan) / 100.0;
            let pan = &mut n.expressions.pan;
            *pan = Some(shifted(NoteExpressionKind::Pan, pan.unwrap_or(0.0), shift));
        }
        if section.tuning > 0 {
            // Tuning's expression is in semitones.
            let shift = dice.value(n, Draw::Tuning, 0) * amount(section.tuning) / 100.0;
            let tuning = &mut n.expressions.tuning;
            *tuning = Some(shifted(
                NoteExpressionKind::Tuning,
                tuning.unwrap_or(0.0),
                shift,
            ));
            // `curves[0]` is Tuning's (`ExpandedNote::curves`).
            for p in &mut n.curves[0] {
                p.value = shifted(NoteExpressionKind::Tuning, p.value, shift);
            }
        }
    }
    expanded
}

/// `value` moved by `shift`, kept within `kind`'s range.
fn shifted(kind: NoteExpressionKind, value: f32, shift: f32) -> f32 {
    let (lo, hi) = kind.range();
    (value + shift).clamp(lo, hi)
}

/// Velocity: every note's velocity moved by the Range around the centre, then the Offset,
/// rounded and kept to 1..=127. Release velocities and expressions are left alone.
fn velocity(
    mut expanded: Vec<ExpandedNote>,
    written: &[MidiNote],
    section: &Velocity,
) -> Vec<ExpandedNote> {
    if !section.enabled {
        return expanded;
    }
    let centre = section
        .centre
        .map_or_else(|| mean_velocity(written), f32::from);
    for n in &mut expanded {
        let moved =
            centre + (f32::from(n.velocity) - centre) * section.range + f32::from(section.offset);
        n.velocity = moved.round().clamp(1.0, 127.0) as u8;
    }
    expanded
}

/// The mean velocity of every written note (not the crop, the pass or what Chance skips),
/// 64 for a clip without notes.
fn mean_velocity(written: &[MidiNote]) -> f32 {
    if written.is_empty() {
        return 64.0;
    }
    let sum: u32 = written.iter().map(|n| u32::from(n.velocity)).sum();
    sum as f32 / written.len() as f32
}

/// Whether a clip's notes go through its track's MIDI effects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum MidiEffects {
    #[default]
    Follow,
    Bypass,
}
