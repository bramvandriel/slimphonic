//! How a MIDI clip's written notes are played: the clip's performance settings (a master
//! switch, a seed, and one block per section) and whether its notes go through the track's
//! MIDI effects. Pure data: the piano roll's pane edits it, `project.rs` saves it, and every
//! carrier of a clip's content (`MidiClip::expansion_key`, `snapshot_clone`, the app undo's
//! clip snapshot, the piano roll's `UndoSnapshot`, `clone_midi_clip_with`) takes it whole,
//! so a new section touches only this file and the project mapping.

use crate::lock::LockIgnorePoison;
use crate::midi_clip::{
    ContentSegment, ExpandedNote, LoopRegion, MidiNote, NoteExpressionKind, NoteKey,
};
use std::hash::{Hash, Hasher};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};

#[cfg(test)]
mod tests;

/// Chance: the % chance each note plays.
pub(crate) const CHANCE: RangeInclusive<u8> = 0..=100;
pub(crate) const CHANCE_DEFAULT: u8 = 100;
/// Chance's Skew: positive skips a chord's high tones first, negative its low ones.
pub(crate) const CHANCE_SKEW: RangeInclusive<i8> = -100..=100;

/// The Arp's Rate: steps per beat, one of the grid's divisions (`GRID_OPTIONS`).
pub(crate) const ARP_RATE_DEFAULT: u32 = 4;
/// The Arp's Range, in octaves.
pub(crate) const ARP_RANGE: RangeInclusive<u8> = 1..=arp_patterns::MAX_RANGE;

/// Velocity's Range: the factor on a note's distance from the centre (0 equalises, 2 doubles).
pub(crate) const VELOCITY_RANGE: RangeInclusive<f32> = 0.0..=2.0;
pub(crate) const VELOCITY_RANGE_DEFAULT: f32 = 1.0;
/// Velocity's Offset, added after the Range.
pub(crate) const VELOCITY_OFFSET: RangeInclusive<i8> = -64..=64;
/// A stored centre lies within the velocities a note can have; a fraction, as an average is.
pub(crate) const VELOCITY_CENTRE: RangeInclusive<f32> = 1.0..=127.0;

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
/// Notes starting within this of a chord's first note belong to that chord: 25 % of the 1/4
/// step, in beats.
pub(crate) const CHORD_WINDOW: f32 = 0.25 * QUARTER_STEP;
/// Strum's Speed: % of the 1/4 step each tone starts after the one before it.
pub(crate) const STRUM_SPEED: RangeInclusive<u8> = 1..=50;
pub(crate) const STRUM_SPEED_DEFAULT: u8 = 10;
/// Flam's Time: % of the 1/4 step a grace note starts before its note (0: no Flam).
pub(crate) const FLAM_TIME: RangeInclusive<u8> = 0..=32;
pub(crate) const FLAM_TIME_DEFAULT: u8 = 0;
/// Flam's Grace level: % of its note's velocity a grace note plays at (0: no Flam).
pub(crate) const FLAM_LEVEL: RangeInclusive<u8> = 0..=90;
pub(crate) const FLAM_LEVEL_DEFAULT: u8 = 50;
/// Flam's Above: only notes with a velocity above it get a grace note (0: every note).
pub(crate) const FLAM_ABOVE: RangeInclusive<u8> = 0..=127;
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
    pub(crate) chance: Chance,
    pub(crate) arp: Arp,
    pub(crate) strum: Strum,
    pub(crate) flam: Flam,
    pub(crate) humanize: Humanize,
    pub(crate) velocity: Velocity,
}

/// Chance: each note plays with a chance, a chord's high or low tones first by the Skew.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Chance {
    /// Within [`CHANCE`].
    pub(crate) chance: u8,
    /// Within [`CHANCE_SKEW`].
    pub(crate) skew: i8,
    /// A chord's root always plays (named in the project's key).
    pub(crate) protect_root: bool,
}

impl Default for Chance {
    fn default() -> Self {
        Self {
            chance: CHANCE_DEFAULT,
            skew: 0,
            protect_root: false,
        }
    }
}

impl Chance {
    /// Every note would play: at 100 % no Skew lowers a tone's chance.
    pub(crate) fn is_neutral(&self) -> bool {
        self.chance == 100
    }

    /// The chance a tone at `t` in its chord (0 the lowest, 1 the highest, 0.5 a single
    /// note) plays: C - S x (2t - 1) x min(C, 1 - C), within [0, 1], so the mean over a
    /// chord stays C while the Skew moves the chance from one end to the other.
    pub(crate) fn probability(&self, t: f32) -> f32 {
        let c = f32::from(self.chance) / 100.0;
        let s = f32::from(self.skew) / 100.0;
        (c - s * (2.0 * t - 1.0) * c.min(1.0 - c)).clamp(0.0, 1.0)
    }
}

/// Arp: each chord played as a pattern of steps (`crates/arp_patterns`), a step every
/// `1/rate` beat over `range` octaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Arp {
    /// `None`: Off.
    pub(crate) pattern: Option<arp_patterns::Pattern>,
    /// One of `GRID_OPTIONS`.
    pub(crate) rate: u32,
    /// Within [`ARP_RANGE`].
    pub(crate) range: u8,
}

impl Default for Arp {
    fn default() -> Self {
        Self {
            pattern: None,
            rate: ARP_RATE_DEFAULT,
            range: *ARP_RANGE.start(),
        }
    }
}

impl Arp {
    /// Off: no pattern is chosen.
    pub(crate) fn is_neutral(&self) -> bool {
        self.pattern.is_none()
    }
}

/// Strum: the tones of each chord start one after the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Strum {
    /// `None`: Off.
    pub(crate) direction: Option<StrumDirection>,
    /// Within [`STRUM_SPEED`].
    pub(crate) speed: u8,
}

impl Default for Strum {
    fn default() -> Self {
        Self {
            direction: None,
            speed: STRUM_SPEED_DEFAULT,
        }
    }
}

impl Strum {
    /// Off: no direction is chosen.
    pub(crate) fn is_neutral(&self) -> bool {
        self.direction.is_none()
    }
}

/// The order a chord's tones start in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum StrumDirection {
    /// Lowest first.
    #[default]
    Up,
    /// Highest first.
    Down,
    /// Up and Down by turns, chord by chord, starting Up at each pass.
    Alternate,
}

impl StrumDirection {
    pub(crate) const ALL: [Self; 3] = [Self::Up, Self::Down, Self::Alternate];

    /// Its name in the pane.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Up => "Up",
            Self::Down => "Down",
            Self::Alternate => "Alternate",
        }
    }

    /// Its stable id in the project file.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Alternate => "alternate",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|d| d.id() == id)
    }
}

/// Flam: a short, softer grace note just before each note, as a drummer plays a flam.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Flam {
    /// Within [`FLAM_TIME`].
    pub(crate) time: u8,
    /// Within [`FLAM_LEVEL`].
    pub(crate) level: u8,
    /// Within [`FLAM_ABOVE`].
    pub(crate) above: u8,
}

impl Default for Flam {
    fn default() -> Self {
        Self {
            time: FLAM_TIME_DEFAULT,
            level: FLAM_LEVEL_DEFAULT,
            above: 0,
        }
    }
}

impl Flam {
    /// No grace note comes of it: a Time or a Level of 0.
    pub(crate) fn is_neutral(&self) -> bool {
        self.time == 0 || self.level == 0
    }
}

/// Humanize: small seeded changes to each note, every amount within its `HUMANIZE_*` range
/// (all 0 by default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Humanize {
    pub(crate) timing: u8,
    pub(crate) length: u8,
    pub(crate) velocity: u8,
    pub(crate) release_velocity: u8,
    pub(crate) pan: u8,
    pub(crate) tuning: u8,
}

impl Humanize {
    /// No amount would move anything.
    pub(crate) fn is_neutral(&self) -> bool {
        let Self {
            timing,
            length,
            velocity,
            release_velocity,
            pan,
            tuning,
        } = *self;
        [timing, length, velocity, release_velocity, pan, tuning] == [0; 6]
    }
}

/// Velocity: new = centre + (v - centre) x range + offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Velocity {
    /// Within [`VELOCITY_RANGE`].
    pub(crate) range: f32,
    /// Within [`VELOCITY_OFFSET`].
    pub(crate) offset: i8,
    /// `None`: the average velocity of the clip's written notes ([`Self::centre`]). `Some`
    /// (within [`VELOCITY_CENTRE`]) only on a printed copy, which keeps its original's exact
    /// centre though Chance removed notes.
    pub(crate) centre: Option<f32>,
}

impl Default for Velocity {
    fn default() -> Self {
        Self {
            range: VELOCITY_RANGE_DEFAULT,
            offset: 0,
            centre: None,
        }
    }
}

impl Velocity {
    /// No velocity would move: a Range of 1 and an Offset of 0.
    pub(crate) fn is_neutral(&self) -> bool {
        self.range == 1.0 && self.offset == 0
    }

    /// The centre the Range works around: the stored one, else the written notes' mean.
    pub(crate) fn centre(&self, written: &[MidiNote]) -> f32 {
        self.centre.unwrap_or_else(|| mean_velocity(written))
    }

    fn hash_into(&self, hasher: &mut impl Hasher) {
        let Self {
            range,
            offset,
            centre,
        } = self;
        (range.to_bits(), offset, centre.map(f32::to_bits)).hash(hasher);
    }
}

impl Performance {
    /// Every section off; the seed mixed from the clip's id, so two clips never vary alike.
    pub(crate) fn new(clip_id: u64) -> Self {
        Self {
            enabled: false,
            seed: xorshift::mix(clip_id),
            vary_per_pass: false,
            chance: Chance::default(),
            arp: Arp::default(),
            strum: Strum::default(),
            flam: Flam::default(),
            humanize: Humanize::default(),
            velocity: Velocity::default(),
        }
    }

    /// No note would change: the master switch is off, or every section is.
    pub(crate) fn is_neutral(&self) -> bool {
        !self.enabled
            || (self.chance.is_neutral()
                && self.arp.is_neutral()
                && self.strum.is_neutral()
                && self.flam.is_neutral()
                && self.velocity.is_neutral()
                && self.humanize.is_neutral())
    }

    /// Streams every value into `hasher`, floats by their bits. Destructured, so a new
    /// field must be named here.
    pub(crate) fn hash_into(&self, hasher: &mut impl Hasher) {
        let Self {
            enabled,
            seed,
            vary_per_pass,
            chance,
            arp,
            strum,
            flam,
            humanize,
            velocity,
        } = self;
        (
            enabled,
            seed,
            vary_per_pass,
            chance,
            arp,
            strum,
            flam,
            humanize,
        )
            .hash(hasher);
        velocity.hash_into(hasher);
    }

    /// Print has something to write: the panel changes notes.
    pub(crate) fn offers_print(&self) -> bool {
        !self.is_neutral()
    }

    /// Print without Arp is offered: the Arp is on, and every pass skips alike, so one copy
    /// of the written notes can hold what Chance decided.
    pub(crate) fn offers_print_without_arp(&self) -> bool {
        self.enabled && !self.arp.is_neutral() && !self.vary_per_pass
    }

    /// What the clip plays depends on the project's key: Protect root names chords in it.
    /// The one rule for every cache and digest the key joins ([`Self::hash_key_into`]).
    pub(crate) fn reads_key(&self) -> bool {
        self.enabled && !self.chance.is_neutral() && self.chance.protect_root
    }

    /// Streams `key` into `hasher` when [`Self::reads_key`], nothing otherwise: a key change
    /// rebuilds (or marks stale) only what plays a clip that reads it.
    pub(crate) fn hash_key_into(&self, key: NoteKey, hasher: &mut impl Hasher) {
        if self.reads_key() {
            // As the chords read it: the tonic and the scale's pitch classes.
            chord_key(key).hash(hasher);
        }
    }
}

/// The notes `expanded` (one placement's [`crate::midi_clip::expand_notes`] of `written`
/// over `segments`, its [`crate::midi_clip::content_segments`], in a window of `window_len`
/// beats) play under `performance`: each section in the plan's fixed order, a section
/// switched off passing its input through. `roots` marks each written note that is the root of
/// its chord ([`root_flags`]); Protect root needs it, so `None` protects nothing. Pure, so a
/// clip placed twice performs alike.
pub(crate) fn perform(
    expanded: Vec<ExpandedNote>,
    written: &[MidiNote],
    segments: &[ContentSegment],
    window_len: f32,
    performance: &Performance,
    roots: Option<&[bool]>,
) -> Vec<ExpandedNote> {
    if !performance.enabled {
        return expanded;
    }
    let dice = Dice::new(written, performance);
    let edges = Edges {
        segments,
        window_len,
    };
    let expanded = chance(expanded, &dice, roots, &performance.chance);
    let expanded = arp(expanded, &dice, &edges, &performance.arp);
    let expanded = strum(expanded, &edges, &performance.strum);
    let (expanded, grace) = flam(expanded, &performance.flam);
    let expanded = humanize(expanded, &grace, &dice, &edges, &performance.humanize);
    velocity(expanded, written, &performance.velocity)
}

/// The pane's Print entries (`app_midi/print.rs` writes them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrintKind {
    /// Every note the placement plays, as performed, into plain notes.
    Flat,
    /// The written notes Chance keeps; the Arp and the sections after it stay live.
    WithoutArp,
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

/// What the piano roll's played view draws: each written note's [`PlayedNote`], the notes
/// Chance skipped and the notes the panel added.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PlayedNotes {
    /// By note id; a note that does not play has none.
    pub(crate) written: std::collections::HashMap<u64, PlayedNote>,
    /// The ids of the notes in the window that Chance skipped; a note outside the window is
    /// neither here nor in `written`.
    pub(crate) skipped: std::collections::HashSet<u64>,
    pub(crate) added: Vec<AddedNote>,
}

impl PlayedNotes {
    /// How the written note `id` first plays.
    pub(crate) fn get(&self, id: &u64) -> Option<&PlayedNote> {
        self.written.get(id)
    }

    /// Whether Chance skipped the written note `id` in the shown pass.
    pub(crate) fn is_skipped(&self, id: &u64) -> bool {
        self.skipped.contains(id)
    }
}

/// A note the panel added (`ExpandedNote::added`), as the played view draws it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AddedNote {
    /// In content beats.
    pub(crate) start: f32,
    pub(crate) length: f32,
    pub(crate) pitch: u8,
    pub(crate) velocity: u8,
}

/// One random quantity a section draws: a note's draws of different kinds are independent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Draw {
    Timing,
    Length,
    Velocity,
    ReleaseVelocity,
    Pan,
    Tuning,
    /// After the older kinds, so they keep their draws.
    Chance,
    /// The Arp's Random pattern, per step.
    Arp,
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
    /// pass on; every pass draws as the first with it off), kind and arp step
    /// (`ExpandedNote::step`), so each step of an arpeggio draws its own.
    fn value(&self, n: &ExpandedNote, kind: Draw) -> f32 {
        // The top 24 bits, exact in an f32: [0, 2) less 1.
        (self.bits(n, kind, n.step) >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }

    /// The Arp's Random pick for step `step` of the arpeggio whose lowest tone held at its
    /// chord start is `lowest`.
    fn arp_random(&self, lowest: &ExpandedNote, step: u32) -> u32 {
        (self.bits(lowest, Draw::Arp, step) >> 32) as u32
    }

    /// The 64 random bits behind [`Self::value`].
    fn bits(&self, n: &ExpandedNote, kind: Draw, step: u32) -> u64 {
        let [pitch, tick, rank] =
            self.keys
                .get(n.source)
                .copied()
                .unwrap_or([u64::from(n.note), 0, 0]);
        let pass = if self.vary_per_pass { n.pass } else { 0 };
        xorshift::seed(&[
            self.seed,
            pitch,
            tick,
            rank,
            u64::from(pass),
            kind as u64,
            u64::from(step),
        ])
    }

    /// [`Self::value`] mapped to [0, 1) (exactly: both steps are exact in an f32).
    fn unit(&self, n: &ExpandedNote, kind: Draw) -> f32 {
        (self.value(n, kind) + 1.0) * 0.5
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

/// The chords of one placement's notes: each pass's notes in start order, cut into groups
/// whose starts lie within [`CHORD_WINDOW`] of the group's first note, each group's tones low
/// to high. Built by [`chords`], the one grouping rule of every chord-aware section.
pub(crate) struct Chords {
    /// Indices into the notes, chord after chord, each chord's tones by pitch (equal pitches
    /// in start order).
    order: Vec<usize>,
    /// Where each chord starts in `order`, then `order.len()`.
    bounds: Vec<usize>,
}

impl Chords {
    /// Each chord's tones, as indices into the notes, lowest first; a single note is a chord
    /// of one.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &[usize]> {
        self.bounds.windows(2).map(|w| &self.order[w[0]..w[1]])
    }
}

/// Groups `notes` (as they stand when the section runs) into [`Chords`]. Anchored on each
/// group's first note, so a run of close notes does not chain into one long chord; a group
/// never spans two passes.
pub(crate) fn chords(notes: &[ExpandedNote]) -> Chords {
    // Room for f32 rounding of a placement's offsets, far below any written difference.
    const ROUNDING: f32 = 1e-4;
    let mut order: Vec<usize> = (0..notes.len()).collect();
    // Stable: notes starting together keep their order.
    order.sort_by(|&a, &b| {
        let (a, b) = (&notes[a], &notes[b]);
        a.pass.cmp(&b.pass).then(a.offset.total_cmp(&b.offset))
    });
    let mut bounds = Vec::new();
    let mut anchor: Option<&ExpandedNote> = None;
    for (k, &i) in order.iter().enumerate() {
        let n = &notes[i];
        let joins = anchor
            .is_some_and(|a| a.pass == n.pass && n.offset - a.offset <= CHORD_WINDOW + ROUNDING);
        if !joins {
            bounds.push(k);
            anchor = Some(n);
        }
    }
    bounds.push(order.len());
    for w in bounds.windows(2) {
        order[w[0]..w[1]].sort_by_key(|&i| notes[i].note);
    }
    Chords { order, bounds }
}

/// Chance: each tone plays when its draw is under its [`Chance::probability`], `t` its place
/// among its chord's tones low to high; a skipped note is removed. With Protect root on, a
/// note `roots` marks always plays.
fn chance(
    expanded: Vec<ExpandedNote>,
    dice: &Dice,
    roots: Option<&[bool]>,
    section: &Chance,
) -> Vec<ExpandedNote> {
    if section.is_neutral() {
        return expanded;
    }
    let mut plays = vec![false; expanded.len()];
    for tones in chords(&expanded).iter() {
        let last = tones.len().saturating_sub(1);
        for (k, &i) in tones.iter().enumerate() {
            let n = &expanded[i];
            let t = if last == 0 {
                0.5
            } else {
                k as f32 / last as f32
            };
            let protected = section.protect_root
                && roots.is_some_and(|r| r.get(n.source).copied().unwrap_or(false));
            plays[i] = protected || dice.unit(n, Draw::Chance) < section.probability(t);
        }
    }
    expanded
        .into_iter()
        .zip(plays)
        .filter_map(|(n, plays)| plays.then_some(n))
        .collect()
}

/// The project's key as `crates/chords` reads one: its tonic and its scale's pitch classes.
pub(crate) fn chord_key((root, scale): NoteKey) -> ::chords::Key {
    let degrees = scale.intervals().iter().fold(0, |mask, &i| {
        mask | 1 << (i32::from(root) + i).rem_euclid(12)
    });
    ::chords::Key::new(root, degrees)
}

// Tests: how many chords this thread named for Protect root.
#[cfg(test)]
thread_local! {
    pub(crate) static CHORDS_NAMED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether each written note (indexed as `written`) is the root of its chord: the notes
/// grouped by [`chords`]'s rule over their written starts (a group never crossing a loop
/// marker, as a pass never does), each group of two or more named by `identify` in `key`,
/// its notes whose `role_of` is the root marked. A single note is its own root.
pub(crate) fn root_flags(
    written: &[MidiNote],
    region: Option<LoopRegion>,
    key: ::chords::Key,
) -> Vec<bool> {
    let as_expanded = written_by_zone(written, region);
    let mut flags = vec![true; written.len()];
    let mut pitches = Vec::new();
    for tones in chords(&as_expanded).iter().filter(|t| t.len() > 1) {
        pitches.clear();
        pitches.extend(tones.iter().map(|&i| written[i].note));
        #[cfg(test)]
        CHORDS_NAMED.with(|c| c.set(c.get() + 1));
        let reading = ::chords::identify(&pitches, Some(key), ::chords::Options::default());
        for &i in tones {
            flags[i] =
                reading.is_some_and(|r| r.chord.role_of(written[i].note) == ::chords::Role::Root);
        }
    }
    flags
}

/// Each written note as an expanded one at its written start, its pass the stretch of the clip
/// it starts in (the intro, the loop, after the loop), so [`chords`] never groups across a
/// loop marker. No expressions: the clip-wide readers here look at pitches and starts.
fn written_by_zone(written: &[MidiNote], region: Option<LoopRegion>) -> Vec<ExpandedNote> {
    let zone = |start: f32| match region {
        Some(r) if start >= r.end => 2,
        Some(r) if start >= r.start => 1,
        _ => 0,
    };
    written
        .iter()
        .enumerate()
        .map(|(i, n)| ExpandedNote {
            note: n.note,
            offset: n.start_beat,
            length_beats: n.length_beats,
            velocity: n.velocity,
            release_velocity: n.release_velocity,
            expressions: Default::default(),
            curves: Default::default(),
            source: i,
            pass: zone(n.start_beat),
            step: 0,
            added: false,
        })
        .collect()
}

/// Which written notes (indexed as `written`) Chance skips with every pass drawing alike
/// (Vary per pass off): chords grouped by their written starts as [`root_flags`] groups them,
/// `roots` as [`perform`] takes them. All `false` while Chance changes nothing. Print without
/// Arp leaves these notes out.
pub(crate) fn chance_skips(
    written: &[MidiNote],
    region: Option<LoopRegion>,
    performance: &Performance,
    roots: Option<&[bool]>,
) -> Vec<bool> {
    let mut skipped = vec![false; written.len()];
    if !performance.enabled || performance.chance.is_neutral() {
        return skipped;
    }
    skipped.fill(true);
    let dice = Dice::new(written, performance);
    for n in chance(
        written_by_zone(written, region),
        &dice,
        roots,
        &performance.chance,
    ) {
        skipped[n.source] = false;
    }
    skipped
}

/// A clip's [`root_flags`], kept between builds (`MidiClip::root_flags`) so a chord is named
/// once however many passes and placements play it, and named again only when the notes,
/// the loop markers or the key change. Behind a `Mutex` because every reader of a clip holds
/// it by shared reference; only the GUI thread takes it.
#[derive(Default)]
pub(crate) struct RootCache(Mutex<Option<(RootKey, Arc<[bool]>)>>);

/// What [`root_flags`] are built from: the notes' generation, both loop markers' bits and
/// the key.
pub(crate) type RootKey = (u64, u32, u32, ::chords::Key);

impl Clone for RootCache {
    fn clone(&self) -> Self {
        Self(Mutex::new(self.0.lock_ignore_poison().clone()))
    }
}

impl RootCache {
    /// The flags for `key`, built by `build` only when the kept ones are for another key.
    pub(crate) fn get(&self, key: RootKey, build: impl FnOnce() -> Vec<bool>) -> Arc<[bool]> {
        let mut kept = self.0.lock_ignore_poison();
        match &*kept {
            Some((k, flags)) if *k == key => flags.clone(),
            _ => {
                let flags: Arc<[bool]> = build().into();
                *kept = Some((key, flags.clone()));
                flags
            }
        }
    }
}

/// Arp: one arpeggio per pass, restarted at every chord start (a group of [`chords`], a
/// single note included). From a chord start a step every `1/rate` beat, its counter from 0,
/// until the next chord start of the pass or until no written note is held, whichever comes
/// first; so a note held over a chord change joins the new chord rather than keeping an
/// arpeggio of its own going. Each step draws among every note of the pass held at its time
/// (started in this or an earlier chord, its end after the step), low to high. A step's notes
/// are a step long, cut where the arpeggio stops and by the edges, with the velocities and
/// start expressions of the tone they play and no curves; a note an octave offset pushes out
/// of the piano roll's range is dropped. Random draws per step, keyed on the lowest tone held
/// at the chord start. Each written note's first step at its own octave in the pass is that
/// note's occurrence; every other step note is `added`, and a note no step plays that way has
/// none.
fn arp(
    expanded: Vec<ExpandedNote>,
    dice: &Dice,
    edges: &Edges<'_>,
    section: &Arp,
) -> Vec<ExpandedNote> {
    use arp_patterns::{Tone, MAX_STEP_TONES};
    // Room for f32 rounding of the step times, far below a step.
    const ROUNDING: f32 = 1e-4;
    let Some(pattern) = section.pattern else {
        return expanded;
    };
    let step_len = 1.0 / section.rate.max(1) as f32;
    let range = u16::from(crate::piano_roll::LOW_NOTE)..=u16::from(crate::piano_roll::HIGH_NOTE);
    let end_of = |i: usize| expanded[i].offset + expanded[i].length_beats;
    let chords = chords(&expanded);
    let groups: Vec<&[usize]> = chords.iter().collect();
    let start_of = |tones: &[usize]| {
        tones
            .iter()
            .map(|&i| expanded[i].offset)
            .fold(f32::INFINITY, f32::min)
    };
    let mut out = Vec::with_capacity(expanded.len() * 4);
    // The pass's notes that may still be held, by pitch (equal pitches in start order).
    let mut live: Vec<usize> = Vec::new();
    // Per step: the held notes, as indices into `expanded`, low to high.
    let mut held = Vec::new();
    let mut step_tones = [Tone::default(); MAX_STEP_TONES];
    // Which written notes a step has already played at their own octave.
    let mut sounded = vec![false; expanded.len()];
    for (g, tones) in groups.iter().enumerate() {
        let pass = expanded[tones[0]].pass;
        let start = start_of(tones);
        if g > 0 && expanded[groups[g - 1][0]].pass != pass {
            live.clear();
        }
        live.retain(|&i| end_of(i) > start + ROUNDING);
        live.extend_from_slice(tones);
        // Stable: equal pitches keep their start order.
        live.sort_by_key(|&i| expanded[i].note);
        let next = groups
            .get(g + 1)
            .filter(|t| expanded[t[0]].pass == pass)
            .map_or(f32::INFINITY, |t| start_of(t));
        let stop = live
            .iter()
            .map(|&i| end_of(i))
            .fold(f32::NEG_INFINITY, f32::max)
            .min(next);
        // Random's key: the lowest tone held at the chord start.
        let mut key_tone = None;
        for step in 0u32.. {
            let at = start + step as f32 * step_len;
            if at >= stop - ROUNDING {
                break;
            }
            held.clear();
            held.extend(live.iter().copied().filter(|&i| end_of(i) > at + ROUNDING));
            let key = *key_tone.get_or_insert(held[0]);
            let random = dice.arp_random(&expanded[key], step);
            let count = arp_patterns::step(
                pattern,
                step,
                held.len(),
                section.range,
                random,
                &mut step_tones,
            );
            for tone in &step_tones[..count] {
                let i = held[tone.index];
                let n = &expanded[i];
                let pitch = u16::from(n.note) + 12 * u16::from(tone.octave);
                if tone.octave > 0 && !range.contains(&pitch) {
                    continue;
                }
                let first = tone.octave == 0 && !sounded[i];
                sounded[i] |= first;
                let mut note = ExpandedNote {
                    note: pitch as u8,
                    offset: at,
                    length_beats: step_len.min(stop - at),
                    velocity: n.velocity,
                    release_velocity: n.release_velocity,
                    expressions: n.expressions,
                    curves: Default::default(),
                    source: n.source,
                    pass: n.pass,
                    step,
                    added: !first,
                };
                edges.place(&mut note, at);
                out.push(note);
            }
        }
    }
    out
}

/// Strum: in each chord of two or more tones, the k-th tone in strum order (from 0) starts
/// k x Speed % of the 1/4 step after its own start. Up runs low to high, Down high to low,
/// Alternate turns between them chord by chord, starting Up at each pass; single notes stay
/// and do not count for Alternate.
fn strum(mut expanded: Vec<ExpandedNote>, edges: &Edges<'_>, section: &Strum) -> Vec<ExpandedNote> {
    let Some(direction) = section.direction else {
        return expanded;
    };
    let step = f32::from(section.speed) / 100.0 * QUARTER_STEP;
    let chords = chords(&expanded);
    let mut pass = None;
    let mut next_up = true;
    for tones in chords.iter().filter(|tones| tones.len() > 1) {
        let this_pass = expanded[tones[0]].pass;
        if pass != Some(this_pass) {
            pass = Some(this_pass);
            next_up = true;
        }
        let up = match direction {
            StrumDirection::Up => true,
            StrumDirection::Down => false,
            StrumDirection::Alternate => {
                next_up = !next_up;
                !next_up
            }
        };
        for (rank, &i) in tones.iter().enumerate() {
            let k = if up { rank } else { tones.len() - 1 - rank };
            let n = &mut expanded[i];
            let to = n.offset + k as f32 * step;
            edges.place(n, to);
        }
    }
    expanded
}

/// Flam: before each note louder than Above, a grace note of the same pitch, written note
/// and pass, starting Time % of the 1/4 step earlier and ending where the note starts, at
/// Level % of its velocity (rounded, at least 1), with the note's start expressions and no
/// curves. A grace note that would start before the placement is dropped; its note plays.
/// Also which notes are grace notes (empty with Flam off): the Arp adds notes too.
fn flam(expanded: Vec<ExpandedNote>, section: &Flam) -> (Vec<ExpandedNote>, Vec<bool>) {
    if section.is_neutral() {
        return (expanded, Vec::new());
    }
    let time = f32::from(section.time) / 100.0 * QUARTER_STEP;
    let level = f32::from(section.level) / 100.0;
    let mut out = Vec::with_capacity(expanded.len() * 2);
    let mut grace = Vec::with_capacity(expanded.len() * 2);
    // A grace note sits directly before its note; Humanize relies on it.
    for n in expanded {
        let start = n.offset - time;
        if n.velocity > section.above && start >= 0.0 {
            grace.push(true);
            out.push(ExpandedNote {
                offset: start,
                length_beats: time,
                velocity: (f32::from(n.velocity) * level).round().max(1.0) as u8,
                expressions: n.expressions,
                curves: Default::default(),
                added: true,
                ..n
            });
        }
        grace.push(false);
        out.push(n);
    }
    (out, grace)
}

/// Humanize: each amount moves every note by its own draw times the amount, either way.
/// Timing shifts the start, Length scales the length (both kept within the edges), Velocity
/// and Release velocity add (kept to 1..=127 and 0..=127), Pan and Tuning shift the start
/// value and every curve point of that expression. The draws key on the written note, the
/// pass and the arp step, so each arp step moves on its own and a grace note (`grace`, as
/// [`flam`] marks them) moves with its note; see [`keep_grace_notes_before_their_notes`]. Works in place, keeping
/// the notes' order.
fn humanize(
    mut expanded: Vec<ExpandedNote>,
    grace: &[bool],
    dice: &Dice,
    edges: &Edges<'_>,
    section: &Humanize,
) -> Vec<ExpandedNote> {
    if section.is_neutral() {
        return expanded;
    }
    let amount = |a: u8| f32::from(a);
    let moves = section.timing > 0 || section.length > 0;
    let is_grace = |i: usize| grace.get(i).copied().unwrap_or(false);
    for (i, n) in expanded.iter_mut().enumerate() {
        if moves {
            let shift = dice.value(n, Draw::Timing) * amount(section.timing) / 100.0 * QUARTER_STEP;
            // A grace note's length is Flam's Time, not a played length to vary.
            if !is_grace(i) {
                let scale = 1.0 + dice.value(n, Draw::Length) * amount(section.length) / 100.0;
                n.length_beats *= scale;
            }
            let to = n.offset + shift;
            edges.place(n, to);
        }
        if section.velocity > 0 {
            let moved = f32::from(n.velocity)
                + (dice.value(n, Draw::Velocity) * amount(section.velocity)).round();
            n.velocity = moved.clamp(1.0, 127.0) as u8;
        }
        if section.release_velocity > 0 {
            let moved = f32::from(n.release_velocity)
                + (dice.value(n, Draw::ReleaseVelocity) * amount(section.release_velocity)).round();
            n.release_velocity = moved.clamp(0.0, 127.0) as u8;
        }
        if section.pan > 0 {
            // Pan's expression runs -1..1, so 100 % is a whole side.
            let shift = dice.value(n, Draw::Pan) * amount(section.pan) / 100.0;
            let pan = &mut n.expressions.pan;
            *pan = Some(shifted(NoteExpressionKind::Pan, pan.unwrap_or(0.0), shift));
        }
        if section.tuning > 0 {
            // Tuning's expression is in semitones.
            let shift = dice.value(n, Draw::Tuning) * amount(section.tuning) / 100.0;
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
    if moves && !grace.is_empty() {
        keep_grace_notes_before_their_notes(&mut expanded, grace);
    }
    expanded
}

/// After Humanize moved a pair the same way, the edges may still have stopped one and not
/// the other (and a grace note shorter than [`MIN_NOTE_BEATS`] was lengthened to it): a
/// grace note is cut to end where its note now starts, and dropped when under half the
/// shortest Time is left. A grace note sounding on into its note would cut the note off on
/// the same pitch. Each grace note's note is the next one ([`flam`]); one walk, in place.
/// `grace` marks the grace notes, indexed as `notes` before the walk.
fn keep_grace_notes_before_their_notes(notes: &mut Vec<ExpandedNote>, grace: &[bool]) {
    // An active Time is at least 1 %.
    let shortest = 0.5 / 100.0 * QUARTER_STEP;
    let mut kept = 0;
    for i in 0..notes.len() {
        if grace[i] {
            let (grace_note, note) = (&notes[i], &notes[i + 1]);
            debug_assert!(
                note.source == grace_note.source && note.pass == grace_note.pass && !grace[i + 1],
                "a grace note sits directly before its note"
            );
            let room = note.offset - grace_note.offset;
            if room < shortest {
                continue;
            }
            notes[i].length_beats = notes[i].length_beats.min(room);
        }
        // Compacts the kept notes in order; `notes[i + 1]` is not touched yet.
        notes.swap(kept, i);
        kept += 1;
    }
    notes.truncate(kept);
}

/// `value` moved by `shift`, kept within `kind`'s range.
fn shifted(kind: NoteExpressionKind, value: f32, shift: f32) -> f32 {
    let (lo, hi) = kind.range();
    (value + shift).clamp(lo, hi)
}

/// Velocity: every note's velocity moved by the Range around the centre
/// ([`Velocity::centre`]), then the Offset,
/// rounded and kept to 1..=127. Release velocities and expressions are left alone.
fn velocity(
    mut expanded: Vec<ExpandedNote>,
    written: &[MidiNote],
    section: &Velocity,
) -> Vec<ExpandedNote> {
    if section.is_neutral() {
        return expanded;
    }
    let centre = section.centre(written);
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
