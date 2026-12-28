//! The Slicer's slice table: how one sample is cut into slices and which key plays each.
//! It holds what the user set (the method and its knobs, manual points, deleted proposals,
//! the key mapping); [`SliceTable::resolve`] turns it, the sample's ranked onsets and its
//! play region into the slices that play. Positions are fractions of the edit-applied,
//! unstretched sample, like [`crate::MarkerSet`]'s. Every edit rule lives here, so the
//! panel only asks.

use std::ops::RangeInclusive;

/// The most slices a table plays.
pub const MAX_SLICES: usize = 64;
/// Divisions' Count.
pub const COUNT_RANGE: RangeInclusive<u8> = 2..=64;
/// Onsets' Min length in milliseconds.
pub const MIN_LENGTH_MS_RANGE: RangeInclusive<f32> = 5.0..=1000.0;
/// A slice's gain in dB.
pub const SLICE_GAIN_DB_RANGE: RangeInclusive<f32> = -24.0..=12.0;
/// A slice's pitch in semitones (the Sampler's Coarse Tune range).
pub const SLICE_PITCH_RANGE: RangeInclusive<f32> = -48.0..=48.0;
/// Manual points a table holds: never more than it can play.
pub const MAX_MANUAL_POINTS: usize = MAX_SLICES;
/// Deleted proposals a table remembers; a delete past this is refused.
pub const MAX_SUPPRESSED: usize = 1024;

/// A slice voice's fade in. A starting value, to be judged by ear.
pub const SLICE_FADE_IN_SECS: f32 = 0.0005;
/// A slice voice's fade out, however it stops. A starting value, to be judged by ear.
pub const SLICE_FADE_OUT_SECS: f32 = 0.002;
/// How far back a slice start looks for a zero crossing ([`crate::zero_crossing_near`]).
/// A starting value, to be judged by ear.
pub const SLICE_SNAP_WINDOW_SECS: f32 = 0.003;

/// The base key's first choice, C3, and the piano strip the Sampler panel draws
/// (`STRIP_RANGE` in the app), which the slices should fit on.
const BASE_KEY_FIRST: u8 = 48;
const STRIP_LOWEST: u8 = 24;
const STRIP_HIGHEST: u32 = 96;

/// How the computed points are made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SliceMethod {
    /// Count equal parts of the play region.
    Divisions,
    /// A point on every grid line of the Sample Tempo from Play Start.
    Beats,
    /// The sample's onsets that pass Sensitivity, no two closer than Min length.
    #[default]
    Onsets,
    /// No computed points but Play Start: only what the user placed.
    Manual,
}

impl SliceMethod {
    pub const ALL: [Self; 4] = [Self::Divisions, Self::Beats, Self::Onsets, Self::Manual];

    fn code(self) -> u8 {
        self as u8
    }

    fn from_code(code: u8) -> Option<Self> {
        Self::ALL.get(usize::from(code)).copied()
    }
}

/// The Beats grid, a note value. A bar is four quarters: the table knows the sample's tempo,
/// not the song's meter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BeatGrid {
    Bar,
    Half,
    Quarter,
    Eighth,
    #[default]
    Sixteenth,
    ThirtySecond,
}

impl BeatGrid {
    pub const ALL: [Self; 6] = [
        Self::Bar,
        Self::Half,
        Self::Quarter,
        Self::Eighth,
        Self::Sixteenth,
        Self::ThirtySecond,
    ];

    /// The grid step in quarter notes.
    pub fn quarters(self) -> f64 {
        4.0 / f64::from(1u8 << (self as u8))
    }

    fn code(self) -> u8 {
        self as u8
    }

    fn from_code(code: u8) -> Option<Self> {
        Self::ALL.get(usize::from(code)).copied()
    }
}

/// Each method's knob values; they all stay when the method changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliceKnobs {
    /// Divisions: how many equal parts.
    pub count: u8,
    /// Beats: the grid.
    pub grid: BeatGrid,
    /// Onsets: `0.0..=1.0`, 0 keeps the strongest onset, 1 every one
    /// ([`SliceTable::passing_onsets`]).
    pub sensitivity: f32,
    /// Onsets: of two onsets closer than this, the weaker goes.
    pub min_length_ms: f32,
}

impl SliceKnobs {
    /// Sensitivity in the middle keeps the square root of the onsets (eight slices on a
    /// two-bar break); Min length 50 ms keeps sixteenths up to 300 BPM and thirty-seconds to 150
    /// while dropping a hit's own flam or ring.
    pub const DEFAULT: Self = Self {
        count: 16,
        grid: BeatGrid::Sixteenth,
        sensitivity: 0.5,
        min_length_ms: 50.0,
    };

    fn clamped(self) -> Self {
        let or_default = |v: f32, range: RangeInclusive<f32>, default: f32| {
            if v.is_nan() {
                default
            } else {
                v.clamp(*range.start(), *range.end())
            }
        };
        Self {
            count: self.count.clamp(*COUNT_RANGE.start(), *COUNT_RANGE.end()),
            grid: self.grid,
            sensitivity: or_default(self.sensitivity, 0.0..=1.0, Self::DEFAULT.sensitivity),
            min_length_ms: or_default(
                self.min_length_ms,
                MIN_LENGTH_MS_RANGE,
                Self::DEFAULT.min_length_ms,
            ),
        }
    }
}

impl Default for SliceKnobs {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A point the user placed or edited, with its settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ManualPoint {
    pub position: f32,
    pub gain_db: f32,
    pub pitch: f32,
    pub reverse: bool,
    /// Switched off, the slice keeps its place but has no key and is sent nowhere.
    pub active: bool,
}

impl ManualPoint {
    pub fn at(position: f32) -> Self {
        Self {
            position,
            gain_db: 0.0,
            pitch: 0.0,
            reverse: false,
            active: true,
        }
    }

    fn is_valid(&self) -> bool {
        fraction_ok(self.position)
            && SLICE_GAIN_DB_RANGE.contains(&self.gain_db)
            && SLICE_PITCH_RANGE.contains(&self.pitch)
    }
}

/// One ranked onset as `resolve` reads it: a position and a strength in `0.0..=1.0`
/// (`onsets::detect_ranked`'s, its frame over the sample's length).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OnsetPoint {
    pub position: f32,
    pub strength: f32,
}

/// One slice that plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slice {
    /// The stored or computed point: what an edit names (the player snaps it to a zero
    /// crossing, [`SLICE_SNAP_WINDOW_SECS`]).
    pub start: f32,
    /// The next slice's start, or Play End.
    pub end: f32,
    /// None above key 127, and for a slice switched off.
    pub key: Option<u8>,
    pub gain_db: f32,
    pub pitch: f32,
    pub reverse: bool,
    /// The user placed or edited it (the panel draws the two kinds in two colours).
    pub manual: bool,
    /// Off: still a cut in the sample, but no key plays it and nothing sends it.
    pub active: bool,
}

/// What [`SliceTable::resolve`] gives: the slices, ascending, and the counts the panel
/// reports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resolved {
    pub slices: Vec<Slice>,
    /// Slices left out over [`MAX_SLICES`].
    pub over_max: usize,
    /// Active slices with no key, above 127.
    pub keys_over_127: usize,
    /// The base key used: the table's, or the one [`base_key_for`] picks for the active
    /// slices.
    pub base_key: u8,
}

/// The table: the method and its knobs, manual points (ascending), suppressed positions
/// (ascending), and the key mapping.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SliceTable {
    method: SliceMethod,
    /// In Manual, the method whose slices still show: until the first edit that places or
    /// moves a point, Manual converts nothing.
    proposals: Option<SliceMethod>,
    knobs: SliceKnobs,
    manual: Vec<ManualPoint>,
    suppressed: Vec<f32>,
    base_key: Option<u8>,
    white_keys: bool,
}

/// The play region in fractions and the sample's length in seconds.
#[derive(Clone, Copy)]
struct Region {
    start: f64,
    end: f64,
    secs: f64,
}

impl Region {
    /// None for an empty region or a sample of no length.
    fn new(sample_secs: f32, play_start: f32, play_end: f32) -> Option<Self> {
        let (start, end) = play_bounds(play_start, play_end);
        let secs = f64::from(sample_secs);
        (end > start && secs.is_finite() && secs > 0.0).then_some(Self { start, end, secs })
    }

    fn contains(&self, p: f64) -> bool {
        (self.start..self.end).contains(&p)
    }
}

/// Play Start and Play End as fractions in `0.0..=1.0`, a NaN at its default.
fn play_bounds(play_start: f32, play_end: f32) -> (f64, f64) {
    let fraction = |v: f32, default: f32| {
        f64::from(if v.is_nan() {
            default
        } else {
            v.clamp(0.0, 1.0)
        })
    };
    (fraction(play_start, 0.0), fraction(play_end, 1.0))
}

/// A computed point and its rank for the cut at [`MAX_SLICES`]: the higher stays.
struct Computed {
    position: f64,
    rank: f64,
}

impl SliceTable {
    pub fn method(&self) -> SliceMethod {
        self.method
    }

    /// The method whose computation the slices come from: the one Manual still shows, else
    /// the method itself.
    pub fn proposal_method(&self) -> SliceMethod {
        self.proposals.unwrap_or(self.method)
    }

    pub fn knobs(&self) -> SliceKnobs {
        self.knobs
    }

    /// Sets the knobs, each kept in its range.
    pub fn set_knobs(&mut self, knobs: SliceKnobs) {
        self.knobs = knobs.clamped();
    }

    pub fn manual_points(&self) -> &[ManualPoint] {
        &self.manual
    }

    pub fn suppressed(&self) -> &[f32] {
        &self.suppressed
    }

    /// The first slice's key once chosen (by the user, or once per sample by the plugin
    /// from [`Resolved::base_key`]); None picks it per resolve.
    pub fn base_key(&self) -> Option<u8> {
        self.base_key
    }

    pub fn set_base_key(&mut self, key: Option<u8>) {
        self.base_key = key.map(|k| k.min(127));
    }

    pub fn white_keys(&self) -> bool {
        self.white_keys
    }

    pub fn set_white_keys(&mut self, on: bool) {
        self.white_keys = on;
    }

    /// The slices that play: the method's computed points over the play region (Play
    /// Start always one of them), less any within the guard of a suppressed or manual
    /// position (Min length in Onsets, half a step in Divisions and Beats, the position
    /// itself in Manual), plus the manual points inside the region; at most
    /// [`MAX_SLICES`] (manual points first, then Onsets' strongest or the earliest),
    /// ascending. The active slices take the keys from the base key on, in order (a slice
    /// switched off has none, so the keys close up over it): the one place a key is given a
    /// slice. `onsets` are the sample's ranked onsets (read only in Onsets).
    pub fn resolve(
        &self,
        onsets: &[OnsetPoint],
        sample_secs: f32,
        sample_bpm: f32,
        play_start: f32,
        play_end: f32,
    ) -> Resolved {
        let Some(region) = Region::new(sample_secs, play_start, play_end) else {
            return Resolved {
                base_key: self.base_key.unwrap_or(BASE_KEY_FIRST),
                ..Resolved::default()
            };
        };
        let (computed, guard, uncounted) = self.computed(onsets, sample_bpm, region);
        let near_kept = |p: f64| {
            self.suppressed
                .iter()
                .chain(self.manual.iter().map(|m| &m.position))
                .any(|&q| {
                    let d = (p - f64::from(q)).abs();
                    d < guard || d == 0.0
                })
        };
        let mut computed: Vec<Computed> = computed
            .into_iter()
            .filter(|c| !near_kept(c.position))
            .collect();
        let manual: Vec<&ManualPoint> = self
            .manual
            .iter()
            .filter(|m| region.contains(f64::from(m.position)))
            .collect();
        let room = MAX_SLICES.saturating_sub(manual.len());
        let over_max = computed
            .len()
            .saturating_add(uncounted)
            .saturating_sub(room);
        if computed.len() > room {
            computed.sort_by(|a, b| b.rank.total_cmp(&a.rank));
            computed.truncate(room);
        }

        let mut slices: Vec<Slice> = manual
            .iter()
            .map(|m| Slice {
                start: m.position,
                end: 0.0,
                key: None,
                gain_db: m.gain_db,
                pitch: m.pitch,
                reverse: m.reverse,
                manual: true,
                active: m.active,
            })
            .chain(computed.iter().map(|c| Slice {
                start: c.position as f32,
                end: 0.0,
                key: None,
                gain_db: 0.0,
                pitch: 0.0,
                reverse: false,
                manual: false,
                active: true,
            }))
            .collect();
        slices.sort_by(|a, b| a.start.total_cmp(&b.start));
        // A computed point that lands in f32 on a manual one's position is one slice.
        slices.dedup_by(|b, a| b.start == a.start && !b.manual);

        let active = slices.iter().filter(|s| s.active).count();
        let base_key = self
            .base_key
            .unwrap_or_else(|| base_key_for(active, self.white_keys));
        let mut keys_over_127 = 0;
        let ends: Vec<f32> = slices
            .iter()
            .skip(1)
            .map(|s| s.start)
            .chain([region.end as f32])
            .collect();
        let mut ordinal = 0;
        for (slice, end) in slices.iter_mut().zip(ends) {
            slice.end = end;
            if !slice.active {
                continue;
            }
            slice.key = u8::try_from(key_of(base_key, ordinal, self.white_keys))
                .ok()
                .filter(|&k| k <= 127);
            keys_over_127 += usize::from(slice.key.is_none());
            ordinal += 1;
        }
        Resolved {
            slices,
            over_max,
            keys_over_127,
            base_key,
        }
    }

    /// Which of `onsets` pass Sensitivity, one flag each: of the `n` onsets inside the play
    /// region, the `round(n ^ sensitivity)` strongest (of two equally strong, the earlier).
    /// A rank, not a strength threshold: detected strengths bunch (a break's hits near 1,
    /// the noise between them near 0), so a threshold left most of the knob's travel doing
    /// nothing; this way 0 keeps the strongest, 1 every onset, and each quarter of the travel
    /// multiplies the count by the same factor. An onset within Min length of Play Start, whose
    /// slice is there anyway, passes and takes no place in the rank. The one rule `resolve` cuts
    /// by and the panel dims the other onsets' marks by.
    pub fn passing_onsets(
        &self,
        onsets: &[OnsetPoint],
        sample_secs: f32,
        play_start: f32,
        play_end: f32,
    ) -> Vec<bool> {
        Region::new(sample_secs, play_start, play_end)
            .map_or_else(|| vec![false; onsets.len()], |r| self.passing_in(onsets, r))
    }

    /// Min length as a fraction of the sample.
    fn min_length(&self, region: Region) -> f64 {
        f64::from(self.knobs.min_length_ms) / 1000.0 / region.secs
    }

    fn passing_in(&self, onsets: &[OnsetPoint], region: Region) -> Vec<bool> {
        let inside =
            |o: &OnsetPoint| o.strength.is_finite() && region.contains(f64::from(o.position));
        let clear = region.start + self.min_length(region);
        let on_start = |o: &OnsetPoint| inside(o) && f64::from(o.position) < clear;
        let mut passing: Vec<bool> = onsets.iter().map(on_start).collect();
        let mut ranked: Vec<usize> = (0..onsets.len())
            .filter(|&i| inside(&onsets[i]) && !passing[i])
            .collect();
        ranked.sort_by(|&a, &b| {
            let (a, b) = (&onsets[a], &onsets[b]);
            b.strength
                .total_cmp(&a.strength)
                .then(a.position.total_cmp(&b.position))
        });
        let n = ranked.len();
        let kept = (n as f64).powf(f64::from(self.knobs.sensitivity)).round() as usize;
        for &i in ranked.iter().take(kept.clamp(n.min(1), n)) {
            passing[i] = true;
        }
        passing
    }

    /// Whether `knobs` would give more slices than [`MAX_SLICES`] in this table's method over
    /// this region (the panel greys such a Count or grid).
    pub fn exceeds_max(
        &self,
        knobs: SliceKnobs,
        sample_secs: f32,
        sample_bpm: f32,
        play_start: f32,
        play_end: f32,
    ) -> bool {
        let mut probe = self.clone();
        probe.set_knobs(knobs);
        probe
            .resolve(&[], sample_secs, sample_bpm, play_start, play_end)
            .over_max
            > 0
    }

    /// The method's points over `region` with their ranks, the guard around a suppressed
    /// or manual position, and how many points past the generated ones the method has
    /// (a fine grid on a long sample is counted, not built).
    fn computed(
        &self,
        onsets: &[OnsetPoint],
        sample_bpm: f32,
        region: Region,
    ) -> (Vec<Computed>, f64, usize) {
        let width = region.end - region.start;
        let steps = |step: f64| {
            if !(step.is_finite() && step > 0.0) {
                let start = Computed {
                    position: region.start,
                    rank: 0.0,
                };
                return (vec![start], 0.0, 0);
            }
            // A point a rounding error short of Play End is no slice.
            let total = ((width / step) - 1e-9).ceil().max(1.0) as usize;
            let built = total.min(MAX_SLICES + MAX_SUPPRESSED + MAX_MANUAL_POINTS);
            let points = (0..built)
                .map(|k| Computed {
                    position: region.start + k as f64 * step,
                    rank: -(k as f64),
                })
                .collect();
            (points, step / 2.0, total - built)
        };
        match self.proposal_method() {
            SliceMethod::Divisions => steps(width / f64::from(self.knobs.count)),
            SliceMethod::Beats => {
                let quarter_secs = 60.0 / f64::from(sample_bpm);
                steps(self.knobs.grid.quarters() * quarter_secs / region.secs)
            }
            SliceMethod::Onsets => {
                let min_length = self.min_length(region);
                (self.onset_points(onsets, region, min_length), min_length, 0)
            }
            SliceMethod::Manual => (
                vec![Computed {
                    position: region.start,
                    rank: 0.0,
                }],
                0.0,
                0,
            ),
        }
    }

    /// Play Start, then the onsets in the region that pass Sensitivity, strongest first;
    /// of two closer than `min_length` the weaker goes.
    fn onset_points(
        &self,
        onsets: &[OnsetPoint],
        region: Region,
        min_length: f64,
    ) -> Vec<Computed> {
        let passing = self.passing_in(onsets, region);
        let mut candidates: Vec<Computed> = onsets
            .iter()
            .zip(passing)
            .filter(|(_, passes)| *passes)
            .map(|(o, _)| Computed {
                position: f64::from(o.position),
                rank: f64::from(o.strength),
            })
            .collect();
        candidates.sort_by(|a, b| {
            b.rank
                .total_cmp(&a.rank)
                .then(a.position.total_cmp(&b.position))
        });
        let mut kept = vec![Computed {
            position: region.start,
            rank: f64::INFINITY,
        }];
        for c in candidates {
            if kept
                .iter()
                .all(|k| (k.position - c.position).abs() >= min_length)
            {
                kept.push(c);
            }
        }
        kept
    }

    /// Adds a manual point at `position`; refused off the sample, on a manual point already
    /// there, or past [`MAX_MANUAL_POINTS`].
    pub fn add_point(&mut self, position: f32) -> bool {
        self.insert_manual(ManualPoint::at(position))
    }

    /// Moves a slice's point to `to`. A manual point moves with its settings; a proposal
    /// is suppressed where it was and a manual point takes its place at `to` (B6: it then
    /// survives every knob turn).
    pub fn move_slice(&mut self, slice: &Slice, to: f32) -> bool {
        if !fraction_ok(to) || self.manual_index(to).is_some() {
            return false;
        }
        if slice.manual {
            let Some(i) = self.manual_index(slice.start) else {
                return false;
            };
            let mut point = self.manual.remove(i);
            point.position = to;
            return self.insert_manual(point);
        }
        self.take_over(slice.start, to)
    }

    /// Sets a slice's gain; a proposal becomes a manual point in place.
    pub fn set_slice_gain(&mut self, slice: &Slice, gain_db: f32) -> bool {
        let gain_db = clamp_in(gain_db, SLICE_GAIN_DB_RANGE);
        self.edit(slice, |p| p.gain_db = gain_db)
    }

    /// Sets a slice's pitch in semitones; a proposal becomes a manual point in place.
    pub fn set_slice_pitch(&mut self, slice: &Slice, semitones: f32) -> bool {
        let semitones = clamp_in(semitones, SLICE_PITCH_RANGE);
        self.edit(slice, |p| p.pitch = semitones)
    }

    /// Plays a slice reversed or not; a proposal becomes a manual point in place.
    pub fn set_slice_reverse(&mut self, slice: &Slice, on: bool) -> bool {
        self.edit(slice, |p| p.reverse = on)
    }

    /// Switches a slice on or off; a proposal becomes a manual point in place.
    pub fn set_slice_active(&mut self, slice: &Slice, on: bool) -> bool {
        self.edit(slice, |p| p.active = on)
    }

    /// Deletes a slice: a manual point is removed, a proposal suppressed until the method
    /// changes.
    pub fn delete_slice(&mut self, slice: &Slice) -> bool {
        if slice.manual {
            return match self.manual_index(slice.start) {
                Some(i) => {
                    self.manual.remove(i);
                    true
                }
                None => false,
            };
        }
        self.suppress(slice.start)
    }

    /// Changes the method: manual points and every knob stay. The suppressed positions go
    /// (they belonged to the old method's proposals), but Manual keeps showing the old
    /// method's slices, so they stay until the first edit there ([`Self::claim_shown`]),
    /// and the way back to that method finds the table as it was.
    pub fn set_method(&mut self, method: SliceMethod) -> bool {
        if method == self.method {
            return false;
        }
        if method == SliceMethod::Manual {
            self.proposals = Some(self.method);
        } else {
            if self.proposals != Some(method) {
                self.suppressed.clear();
            }
            self.proposals = None;
        }
        self.method = method;
        true
    }

    /// The first edit in Manual that places, moves or deletes a point: the `shown` slices
    /// become manual points, so the cut on screen is the user's from here on.
    pub fn claim_shown(&mut self, shown: &[Slice]) {
        if self.proposals.take().is_some() {
            for slice in shown.iter().filter(|s| !s.manual) {
                self.insert_manual(ManualPoint::at(slice.start));
            }
            self.suppressed.clear();
        }
    }

    /// A new sample: its points, suppressed positions and base key describe the old audio
    /// and go; the method, the knobs and White keys stay.
    pub fn clear_for_new_sample(&mut self) {
        self.manual.clear();
        self.suppressed.clear();
        self.base_key = None;
    }

    /// `change` on the slice's manual point, made from the proposal (suppressed there,
    /// a manual point in place) when it is one.
    fn edit(&mut self, slice: &Slice, change: impl FnOnce(&mut ManualPoint)) -> bool {
        if !slice.manual && !self.take_over(slice.start, slice.start) {
            return false;
        }
        let Some(i) = self.manual_index(slice.start) else {
            return false;
        };
        let before = self.manual[i];
        change(&mut self.manual[i]);
        !slice.manual || self.manual[i] != before
    }

    /// The proposal at `from` becomes a manual point at `to` (D1): suppressed where it was,
    /// so no knob turn brings it back. `to` is a valid, free position.
    fn take_over(&mut self, from: f32, to: f32) -> bool {
        self.manual.len() < MAX_MANUAL_POINTS
            && self.suppress(from)
            && self.insert_manual(ManualPoint::at(to))
    }

    fn manual_index(&self, position: f32) -> Option<usize> {
        self.manual.iter().position(|m| m.position == position)
    }

    fn insert_manual(&mut self, point: ManualPoint) -> bool {
        if !point.is_valid()
            || self.manual.len() >= MAX_MANUAL_POINTS
            || self.manual_index(point.position).is_some()
        {
            return false;
        }
        let at = self.manual.partition_point(|m| m.position < point.position);
        self.manual.insert(at, point);
        true
    }

    fn suppress(&mut self, position: f32) -> bool {
        if !fraction_ok(position) || self.suppressed.len() >= MAX_SUPPRESSED {
            return false;
        }
        let at = self.suppressed.partition_point(|&s| s < position);
        if self.suppressed.get(at) != Some(&position) {
            self.suppressed.insert(at, position);
        }
        true
    }
}

fn fraction_ok(p: f32) -> bool {
    (0.0..=1.0).contains(&p)
}

fn clamp_in(v: f32, range: RangeInclusive<f32>) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(*range.start(), *range.end())
    }
}

fn is_black(key: u32) -> bool {
    matches!(key % 12, 1 | 3 | 6 | 8 | 10)
}

/// The key of slice `index` from `base`: chromatic `base + index`, or with `white_keys`
/// the `index`-th white key above `base` (the base itself plays slice 0 whatever its colour).
pub fn key_of(base: u8, index: usize, white_keys: bool) -> u32 {
    let mut key = u32::from(base);
    if !white_keys {
        return key + index as u32;
    }
    for _ in 0..index {
        key += 1;
        while is_black(key) {
            key += 1;
        }
    }
    key
}

/// The base key for `slices` slices (B7): the highest C from C3 down from which every
/// slice fits on the piano strip; when none does, the highest from which they fit
/// below key 128.
pub fn base_key_for(slices: usize, white_keys: bool) -> u8 {
    let last = |base: u8| key_of(base, slices.saturating_sub(1), white_keys);
    let cs = (0..=BASE_KEY_FIRST).rev().step_by(12);
    cs.clone()
        .filter(|&c| c >= STRIP_LOWEST)
        .find(|&c| last(c) <= STRIP_HIGHEST)
        .or_else(|| cs.clone().find(|&c| last(c) <= 127))
        .unwrap_or(0)
}

// --- bytes ---------------------------------------------------------------------------
//
// Version 2, little-endian (version 1 lacks the proposals byte):
//   "SLT" 2 | method u8, proposals u8 (255: none), count u8, grid u8, sensitivity f32, min length ms f32 |
//   base key u8 (255: none), white keys u8 | manual count u16, each: position f32,
//   gain dB f32, pitch f32, flags u8 (bit 0 reversed, bit 1 switched off, so a point
//   written before the switch reads as on) | suppressed count u16, each: position f32.

const MAGIC: &[u8; 3] = b"SLT";
const VERSION: u8 = 2;
const NO_METHOD: u8 = 255;
const NO_BASE_KEY: u8 = 255;
const FLAG_REVERSE: u8 = 1;
const FLAG_OFF: u8 = 2;

impl SliceTable {
    /// The table as plugin state bytes (the layout above).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(22 + self.manual.len() * 13 + self.suppressed.len() * 4);
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.push(self.method.code());
        out.push(self.proposals.map_or(NO_METHOD, SliceMethod::code));
        out.push(self.knobs.count);
        out.push(self.knobs.grid.code());
        out.extend_from_slice(&self.knobs.sensitivity.to_le_bytes());
        out.extend_from_slice(&self.knobs.min_length_ms.to_le_bytes());
        out.push(self.base_key.unwrap_or(NO_BASE_KEY));
        out.push(u8::from(self.white_keys));
        out.extend_from_slice(&(self.manual.len() as u16).to_le_bytes());
        for m in &self.manual {
            out.extend_from_slice(&m.position.to_le_bytes());
            out.extend_from_slice(&m.gain_db.to_le_bytes());
            out.extend_from_slice(&m.pitch.to_le_bytes());
            let reverse = if m.reverse { FLAG_REVERSE } else { 0 };
            let off = if m.active { 0 } else { FLAG_OFF };
            out.push(reverse | off);
        }
        out.extend_from_slice(&(self.suppressed.len() as u16).to_le_bytes());
        for s in &self.suppressed {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    /// A table from [`Self::to_bytes`]'s bytes, and how many values it dropped: what is
    /// valid is kept in order, an invalid setting falls back to its default, an invalid
    /// or out-of-order point is skipped, and a short tail ends the read. Never panics; a
    /// length field never sizes an allocation past the table's caps.
    pub fn from_bytes(bytes: &[u8]) -> (Self, usize) {
        let mut table = Self::default();
        let mut read = Reader { bytes, at: 0 };
        // Version 1 (no proposals byte) is still read: saved songs keep their slicing.
        let version = read
            .take(3)
            .filter(|m| *m == MAGIC.as_slice())
            .and(read.u8());
        if !matches!(version, Some(1 | VERSION)) {
            return (table, 1);
        }
        let mut dropped = 0;
        let mut setting = |valid: bool| dropped += usize::from(!valid);

        let method = read.u8().and_then(SliceMethod::from_code);
        setting(method.is_some());
        table.method = method.unwrap_or_default();
        if version == Some(VERSION) {
            let proposals = read.u8();
            setting(proposals.is_some());
            table.proposals = proposals
                .and_then(SliceMethod::from_code)
                .filter(|_| table.method == SliceMethod::Manual);
        }
        let defaults = SliceKnobs::DEFAULT;
        let count = read.u8().filter(|c| COUNT_RANGE.contains(c));
        setting(count.is_some());
        let grid = read.u8().and_then(BeatGrid::from_code);
        setting(grid.is_some());
        let sensitivity = read.f32().filter(|s| (0.0..=1.0).contains(s));
        setting(sensitivity.is_some());
        let min_length_ms = read.f32().filter(|m| MIN_LENGTH_MS_RANGE.contains(m));
        setting(min_length_ms.is_some());
        table.knobs = SliceKnobs {
            count: count.unwrap_or(defaults.count),
            grid: grid.unwrap_or(defaults.grid),
            sensitivity: sensitivity.unwrap_or(defaults.sensitivity),
            min_length_ms: min_length_ms.unwrap_or(defaults.min_length_ms),
        };
        let base = read.u8();
        setting(base.is_some_and(|b| b <= 127 || b == NO_BASE_KEY));
        table.base_key = base.filter(|&b| b <= 127);
        let white = read.u8();
        setting(matches!(white, Some(0 | 1)));
        table.white_keys = white == Some(1);

        let Some(promised) = read.u16().map(usize::from) else {
            return (table, dropped + 1);
        };
        for _ in 0..promised {
            let Some((point, flags_ok)) = read.manual_point() else {
                // The bytes ended: the rest of the points and the suppressed list are lost.
                let lost = promised - table.manual.len() + 1;
                return (table, dropped + lost);
            };
            let ascending = table
                .manual
                .last()
                .is_none_or(|l| point.position > l.position);
            if flags_ok && point.is_valid() && ascending && table.manual.len() < MAX_MANUAL_POINTS {
                table.manual.push(point);
            }
        }
        dropped += promised - table.manual.len();
        let Some(promised) = read.u16().map(usize::from) else {
            return (table, dropped + 1);
        };
        for _ in 0..promised {
            let Some(position) = read.f32() else {
                break;
            };
            let ascending = table.suppressed.last().is_none_or(|&l| position > l);
            if fraction_ok(position) && ascending && table.suppressed.len() < MAX_SUPPRESSED {
                table.suppressed.push(position);
            }
        }
        dropped += promised - table.suppressed.len();
        (table, dropped)
    }
}

/// Reads little-endian values off a byte slice; None past its end.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let slice = self.bytes.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }

    fn f32(&mut self) -> Option<f32> {
        self.take(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// A manual point and whether its flags byte holds only known flags.
    fn manual_point(&mut self) -> Option<(ManualPoint, bool)> {
        let (position, gain_db, pitch) = (self.f32()?, self.f32()?, self.f32()?);
        let flags = self.u8()?;
        let point = ManualPoint {
            position,
            gain_db,
            pitch,
            reverse: flags & FLAG_REVERSE != 0,
            active: flags & FLAG_OFF == 0,
        };
        Some((point, flags <= FLAG_REVERSE | FLAG_OFF))
    }
}

#[cfg(test)]
mod tests;
