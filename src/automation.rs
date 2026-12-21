//! Automation data model and evaluation. Three layers, mirroring MIDI:
//! `AutomationLibraryClip` (a reusable curve in the project library, no
//! parameter reference), `crate::AutomationClipInstance` (one placement
//! on an Automation track's lane) and `PlacedAutomationClip`/
//! `PlacedAutomationTrack` (the audio thread's flattened, absolute-time
//! view, rebuilt every frame). A clip's curve is one continuous shape
//! (per-segment `tension`); between instances the target holds its last
//! value, and before an Automation track's first instance the value that
//! instance starts on (`evaluate_lane`). Values are a plain 0..100 percentage of the target knob's
//! travel, mapped through its taper (`effects::ControlRange::taper`) at
//! write time.

mod blend;
#[cfg(test)]
mod clip_kind_tests;
pub(crate) mod lfo;
#[cfg(test)]
mod mode_tests;
pub(crate) mod modes;
pub(crate) mod tempo;

use std::cell::RefCell;
use std::sync::Arc;

use crate::parameters::ParameterId;

/// One curve point — a beats-flavored wrapper over `curve::CurvePoint`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AutomationPoint {
    /// Stable identity within its clip.
    pub id: u64,
    /// Clip-relative: `0.0` is this clip's own start.
    pub time_beats: f32,
    /// 0..100 percent of the knob's travel (see the module doc).
    pub value: f32,
    /// This segment's tension, to the next point.
    pub tension: f32,
}

impl AutomationPoint {
    fn to_curve(self) -> curve::CurvePoint {
        // No corner points in automation yet.
        curve::CurvePoint {
            id: self.id,
            time: self.time_beats,
            value: self.value,
            tension: self.tension,
            kind: curve::PointKind::Smooth,
        }
    }
}

/// The curve's value at `time_beats` (clip-relative), clamped outside
/// its span; `None` only with no points.
/// `curve::evaluate_curve`'s lookup, converting only the segment's two
/// points: this runs on the audio thread every block, where collecting a
/// converted copy of the whole curve allocated.
pub(crate) fn evaluate_curve(points: &[AutomationPoint], time_beats: f32) -> Option<f32> {
    let (first, last) = (points.first()?, points.last()?);
    if time_beats <= first.time_beats {
        return Some(first.value);
    }
    if time_beats >= last.time_beats {
        return Some(last.value);
    }
    let i = curve::segment_index(|i| points[i].time_beats, points.len(), time_beats);
    Some(curve::interpolate(
        &points[i].to_curve(),
        &points[i + 1].to_curve(),
        time_beats,
    ))
}

/// What a library clip's values are over, and so where it may be placed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ClipDomain {
    /// A knob's 0..100 % of travel: Automation tracks' lanes and MIDI clips' own lanes.
    #[default]
    Knob,
    /// Tempo over `TEMPO_RANGE`: the tempo row only.
    Tempo,
}

/// The old three shapes, for tests that build a clip of one.
#[cfg(test)]
pub(crate) const KNOB_CLIP: (ClipDomain, ClipMode) = (ClipDomain::Knob, ClipMode::Absolute);
#[cfg(test)]
pub(crate) const TEMPO_CLIP: (ClipDomain, ClipMode) = (ClipDomain::Tempo, ClipMode::Absolute);
#[cfg(test)]
pub(crate) const ADJUSTMENT_CLIP: (ClipDomain, ClipMode) = (ClipDomain::Tempo, ClipMode::Multiply);

/// How a library clip's values combine with what is under it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ClipMode {
    /// The value is the target itself.
    #[default]
    Absolute,
    Add,
    /// A factor on the value under it (the tempo row's adjustment clips).
    Multiply,
}

impl ClipDomain {
    /// The project file's spelling.
    pub fn project_str(self) -> &'static str {
        match self {
            Self::Knob => "knob",
            Self::Tempo => "tempo",
        }
    }

    pub fn from_project_str(s: &str) -> Option<Self> {
        [Self::Knob, Self::Tempo]
            .into_iter()
            .find(|d| d.project_str() == s)
    }
}

impl ClipMode {
    /// The project file's spelling.
    pub fn project_str(self) -> &'static str {
        match self {
            Self::Absolute => "absolute",
            Self::Add => "add",
            Self::Multiply => "multiply",
        }
    }

    pub fn from_project_str(s: &str) -> Option<Self> {
        [Self::Absolute, Self::Add, Self::Multiply]
            .into_iter()
            .find(|m| m.project_str() == s)
    }
}

/// The one placement rule: the domain matches the owner (knob clips on track and MIDI lanes,
/// tempo clips on the tempo row), Add has no meaning on the tempo row yet, and a MIDI clip's
/// lane takes Absolute only.
pub(crate) fn clip_fits(
    domain: ClipDomain,
    mode: ClipMode,
    owner: &crate::lane_owner::LaneOwner,
) -> bool {
    use crate::lane_owner::LaneOwner;
    match owner {
        LaneOwner::Track(_) => domain == ClipDomain::Knob,
        LaneOwner::MidiLane { .. } => domain == ClipDomain::Knob && mode == ClipMode::Absolute,
        LaneOwner::TempoRow => domain == ClipDomain::Tempo && mode != ClipMode::Add,
    }
}

/// Which modes a clip's dropdown offers, from where the clip is placed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModeOffers {
    pub modes: Vec<ClipMode>,
    /// Why the choice is greyed, when it is.
    pub locked: Option<&'static str>,
}

/// The modes a clip of `domain` may take given the owners it is placed on (`clip_fits` for
/// each; an unplaced clip is judged on its domain's own home). A generated clip on the tempo
/// row is locked to Multiply.
pub(crate) fn mode_offers(
    domain: ClipDomain,
    generated: bool,
    owners: &[crate::lane_owner::LaneOwner],
) -> ModeOffers {
    use crate::lane_owner::LaneOwner;
    if generated && (domain == ClipDomain::Tempo || owners.contains(&LaneOwner::TempoRow)) {
        return ModeOffers {
            modes: vec![ClipMode::Multiply],
            locked: Some("A generated clip on the tempo row can only scale the tempo (Multiply)"),
        };
    }
    let home = match domain {
        ClipDomain::Knob => LaneOwner::Track(0),
        ClipDomain::Tempo => LaneOwner::TempoRow,
    };
    let homes = [home];
    let owners = if owners.is_empty() {
        &homes[..]
    } else {
        owners
    };
    let modes = [ClipMode::Absolute, ClipMode::Add, ClipMode::Multiply]
        .into_iter()
        .filter(|&mode| owners.iter().all(|o| clip_fits(domain, mode, o)))
        .collect();
    ModeOffers {
        modes,
        locked: None,
    }
}

/// A reusable automation curve in the project library.
#[derive(Clone)]
pub(crate) struct AutomationLibraryClip {
    pub id: u64,
    pub name: String,
    /// A generator rides on a `Knob` clip or a `Tempo` clip in `Multiply` only.
    pub domain: ClipDomain,
    pub mode: ClipMode,
    /// Sorted by `time_beats`, at least two entries spanning
    /// `[0, length_beats]`.
    pub points: Vec<AutomationPoint>,
    pub length_beats: f32,
    pub show_editor: bool,
    pub next_point_id: u64,
    /// Start the editor scrolled to 0 (mirrors
    /// `MidiClip::needs_scroll_reset`).
    pub needs_scroll_reset: bool,
    pub visible_bars: f32,
    pub scroll_beats: f32,
    /// The editor's snap grid (divisions per beat) and whether it was
    /// seeded from the main window's grid on the first open, as
    /// `MidiClip::grid_division`/`grid_seeded`.
    pub grid_division: u32,
    pub grid_seeded: bool,
    /// The editor's own undo/redo over the point list, the mode and the length (the last
    /// point is the clip's end, so an edit of it changes the length too).
    pub history: crate::edit_history::EditHistory<(Vec<AutomationPoint>, ClipMode, f32)>,
    /// A clip just made by double-clicking an Automation track's lane, as
    /// it was made: closing its first editor with the curve and name still
    /// like this discards it, as an empty new MIDI clip is
    /// (`close_automation_editor`). `None` for every other clip.
    pub discard_if_closed_untouched: Option<UntouchedClip>,
    /// The LFO-macher's parameters when this clip is computed instead of
    /// drawn; `points` is then a flat stub that nothing plays or edits
    /// (`points_for` is what plays). Private: `set_generator` is the one
    /// writer, so no edit can leave a stale render behind.
    generator: Option<lfo::LfoGenerator>,
    /// The LFO editor's own undo history (the generator and the mode before each edit).
    pub generator_history: crate::edit_history::EditHistory<(lfo::LfoGenerator, ClipMode)>,
    /// What `points_for` hands out, kept so a frame's resolvers and lanes
    /// share one copy. GUI thread only.
    render_cache: RefCell<RenderCache>,
}

/// One render: its `(tempo bits, length bits)` key and its points.
type RenderEntry = ((u32, u32), Arc<[AutomationPoint]>);

/// A generated clip's renders, valid for the generator and bar length they were made at
/// (`set_generator` and `set_render_tempo` drop them), one per (tempo, placed length): a
/// free-Hz LFO renders at the tempo where its placement starts, so placements at different
/// tempi keep their own renders. And a drawn clip's points as a shared copy.
#[derive(Clone)]
struct RenderCache {
    /// The tempo of a render asked for without a placement (`points_for`).
    default_bpm_bits: u32,
    bar_bits: u32,
    entries: Vec<RenderEntry>,
    drawn: Option<Arc<[AutomationPoint]>>,
}

impl Default for RenderCache {
    fn default() -> Self {
        Self {
            default_bpm_bits: 120.0_f32.to_bits(),
            bar_bits: 4.0_f32.to_bits(),
            entries: Vec::new(),
            drawn: None,
        }
    }
}

/// Renders kept per generated clip, the oldest dropped first: its natural
/// length, the lengths it is placed at, and a resize drag's latest.
const RENDER_CACHE_CAP: usize = 8;

/// What a new automation clip looked like when it was made (see
/// `AutomationLibraryClip::discard_if_closed_untouched`).
#[derive(Clone)]
pub(crate) struct UntouchedClip {
    name: String,
    points: Vec<AutomationPoint>,
    length_beats: f32,
}

impl UntouchedClip {
    pub fn of(clip: &AutomationLibraryClip) -> Self {
        Self {
            name: clip.name.clone(),
            points: clip.points.clone(),
            length_beats: clip.length_beats,
        }
    }

    /// Whether `clip`'s curve and name are still exactly as made.
    pub fn matches(&self, clip: &AutomationLibraryClip) -> bool {
        self.name == clip.name
            && self.points == clip.points
            && self.length_beats == clip.length_beats
    }
}

impl AutomationLibraryClip {
    /// Whether this clip may be placed on `owner` (`clip_fits`).
    pub fn fits(&self, owner: &crate::lane_owner::LaneOwner) -> bool {
        clip_fits(self.domain, self.mode, owner)
    }

    /// Whether the curve is still the two points `new` made, so a mode change may move it to
    /// the neutral line without throwing a drawing away.
    pub fn is_untouched(&self) -> bool {
        !self.is_generated() && self.points == Self::new(self.id, "", self.length_beats).points
    }

    /// Whether the generator is still as `LfoGenerator::default` made it, so a mode change
    /// may put its Centre on the neutral line without throwing a setting away.
    pub fn generator_is_untouched(&self) -> bool {
        self.generator.as_ref() == Some(&lfo::LfoGenerator::default())
    }

    /// A copy for an undo checkpoint: the content, but not the two editor histories, which
    /// stay with the live clip (`restore_snapshot`). Every field is named so a new one must
    /// choose.
    pub fn snapshot_clone(&self) -> Self {
        Self {
            id: self.id,
            name: self.name.clone(),
            domain: self.domain,
            mode: self.mode,
            points: self.points.clone(),
            length_beats: self.length_beats,
            show_editor: self.show_editor,
            next_point_id: self.next_point_id,
            needs_scroll_reset: self.needs_scroll_reset,
            visible_bars: self.visible_bars,
            scroll_beats: self.scroll_beats,
            grid_division: self.grid_division,
            grid_seeded: self.grid_seeded,
            history: crate::edit_history::EditHistory::new(),
            discard_if_closed_untouched: self.discard_if_closed_untouched.clone(),
            generator: self.generator.clone(),
            generator_history: crate::edit_history::EditHistory::new(),
            render_cache: self.render_cache.clone(),
        }
    }

    /// Whether `other` plays and shows the same curve: what an undo checkpoint restores.
    pub fn same_content(&self, other: &Self) -> bool {
        self.name == other.name
            && self.domain == other.domain
            && self.mode == other.mode
            && self.points == other.points
            && self.length_beats == other.length_beats
            && self.generator == other.generator
    }

    /// Snapshots what the clip's editor edits (the points, or the generator, and the mode)
    /// onto its history, before an edit.
    pub fn push_history(&mut self) {
        match &self.generator {
            Some(generator) => self.generator_history.push((generator.clone(), self.mode)),
            None => self
                .history
                .push((self.points.clone(), self.mode, self.length_beats)),
        }
    }

    pub fn is_tempo(&self) -> bool {
        self.domain == ClipDomain::Tempo
    }

    /// A factor on the tempo under it: the tempo row's adjustment clips.
    pub fn is_adjustment(&self) -> bool {
        self.is_tempo() && self.mode == ClipMode::Multiply
    }

    /// Opens this clip's editor (the app's `open_editor` also focuses it).
    pub fn open_editor(&mut self) {
        self.show_editor = true;
        self.needs_scroll_reset = true;
    }

    /// See `MidiClip::seed_grid_on_first_open`.
    pub fn seed_grid_on_first_open(&mut self, daw_grid_division: u32) {
        if !self.grid_seeded {
            self.grid_division = daw_grid_division;
            self.grid_seeded = true;
        }
    }

    /// A fresh clip: a flat line at 0% from 0 to `length_beats`.
    pub fn new(id: u64, name: impl Into<String>, length_beats: f32) -> Self {
        Self {
            id,
            name: name.into(),
            domain: ClipDomain::Knob,
            mode: ClipMode::Absolute,
            points: vec![
                AutomationPoint {
                    id: 1,
                    time_beats: 0.0,
                    value: 0.0,
                    tension: 0.0,
                },
                AutomationPoint {
                    id: 2,
                    time_beats: length_beats,
                    value: 0.0,
                    tension: 0.0,
                },
            ],
            length_beats,
            show_editor: false,
            next_point_id: 3,
            needs_scroll_reset: true,
            visible_bars: 4.0,
            scroll_beats: 0.0,
            grid_division: 4,
            grid_seeded: false,
            history: crate::edit_history::EditHistory::new(),
            discard_if_closed_untouched: None,
            generator: None,
            generator_history: crate::edit_history::EditHistory::new(),
            render_cache: RefCell::default(),
        }
    }

    /// A generated clip of `lfo` at its natural length (see `set_generator`),
    /// its points a flat stub.
    pub fn new_generated(
        id: u64,
        name: impl Into<String>,
        lfo: lfo::LfoGenerator,
        bar_beats: f32,
    ) -> Self {
        let mut clip = Self::new(id, name, 0.0);
        clip.set_generator(lfo, bar_beats);
        clip
    }

    /// Whether the clip is computed by an LFO. Every point-editing path
    /// (lane hit tests, point drags, bends, the eraser, recording) refuses
    /// such a clip; it can still be selected, moved, duplicated and renamed.
    pub fn is_generated(&self) -> bool {
        self.generator.is_some()
    }

    /// The LFO computing this clip, if it is generated.
    pub fn generator(&self) -> Option<&lfo::LfoGenerator> {
        self.generator.as_ref()
    }

    /// Makes the clip computed by `lfo`, dropping the renders of the old one.
    /// The clip's length becomes the natural one at this meter: the longer of
    /// the fades' minimum and four bars. It is set here, at an edit, and kept
    /// through a meter change, so a meter change moves no placement.
    pub fn set_generator(&mut self, lfo: lfo::LfoGenerator, bar_beats: f32) {
        let natural = lfo.natural_length_beats(bar_beats);
        self.generator = Some(lfo);
        self.render_cache.get_mut().entries.clear();
        self.set_generated_length(natural);
    }

    /// Sets a generated clip's own length (a loaded one keeps its saved
    /// length); its stub follows, as every library clip's points span it.
    pub fn set_generated_length(&mut self, length: f32) {
        if self.length_beats == length {
            return;
        }
        self.length_beats = length;
        self.points = vec![
            AutomationPoint {
                id: 1,
                time_beats: 0.0,
                value: 0.0,
                tension: 0.0,
            },
            AutomationPoint {
                id: 2,
                time_beats: length,
                value: 0.0,
                tension: 0.0,
            },
        ];
    }

    /// Sets the bar length renders are made at (a change drops them) and the tempo of a
    /// render asked for without a placement (`points_for`). Cheap when nothing changed (the
    /// app calls it every frame).
    pub fn set_render_tempo(&mut self, bpm: f32, bar_beats: f32) {
        let cache = self.render_cache.get_mut();
        cache.default_bpm_bits = bpm.to_bits();
        if cache.bar_bits != bar_beats.to_bits() {
            cache.bar_bits = bar_beats.to_bits();
            cache.entries.clear();
        }
    }

    /// How many renders the clip holds, so a test can prove a path never rendered.
    #[cfg(test)]
    pub fn rendered_count(&self) -> usize {
        self.render_cache.borrow().entries.len()
    }

    /// The points a hand may grab: the clip's own, none for a generated one.
    pub fn editable_points(&self) -> &[AutomationPoint] {
        if self.is_generated() {
            &[]
        } else {
            &self.points
        }
    }

    /// The points a placement `length` beats long plays and draws, clip-
    /// relative and shared: a drawn clip's own (the same `Arc` while they are
    /// unchanged, so a resolved lane compares by pointer), or a generated
    /// clip's render at that length, made here on a miss. Rendering on demand
    /// means a lane drawn mid-drag at a new length never shows the stub.
    pub fn points_for(&self, length: f32) -> Arc<[AutomationPoint]> {
        let bpm = f32::from_bits(self.render_cache.borrow().default_bpm_bits);
        self.points_at(length, bpm)
    }

    /// [`Self::points_for`] for a placement that starts where the song plays `bpm`.
    pub fn points_at(&self, length: f32, bpm: f32) -> Arc<[AutomationPoint]> {
        let mut cache = self.render_cache.borrow_mut();
        let Some(lfo) = &self.generator else {
            return match &cache.drawn {
                Some(points) if points[..] == self.points[..] => points.clone(),
                _ => {
                    let points: Arc<[AutomationPoint]> = self.points.as_slice().into();
                    cache.drawn = Some(points.clone());
                    points
                }
            };
        };
        let key = (bpm.to_bits(), length.to_bits());
        if let Some((_, points)) = cache.entries.iter().find(|(k, _)| *k == key) {
            return points.clone();
        }
        let bar_beats = f32::from_bits(cache.bar_bits);
        let points: Arc<[AutomationPoint]> = lfo::render(lfo, bpm, bar_beats, length).into();
        if cache.entries.len() >= RENDER_CACHE_CAP {
            cache.entries.remove(0);
        }
        cache.entries.push((key, points.clone()));
        points
    }
}

/// A recorded stretch of knob or controller moves as a library curve:
/// `samples` are `(song beat, percent)` in recording order, `clip_start_beat` the
/// song beat the clip's beat 0 sits on. The curve opens with
/// `pre_take_percent` at 0 and closes at `clip_len_beats`; samples may span
/// several loop passes (see [`later_pass_wins`]); an exact repeat
/// of the previous value adds nothing, and each change is preceded by a
/// hold point carrying the old value (`HOLD_BEATS` earlier, tension 0), so
/// the curve steps the way the hand moved instead of ramping from the last
/// sample.
pub(crate) fn record_points(
    clip_start_beat: f64,
    clip_len_beats: f64,
    pre_take_percent: f32,
    samples: &[(f64, f32)],
) -> Vec<AutomationPoint> {
    let len = clip_len_beats.max(f64::from(HOLD_BEATS)) as f32;
    let samples = &later_pass_wins(samples);
    let mut points: Vec<AutomationPoint> = Vec::new();
    let push = |points: &mut Vec<AutomationPoint>, time_beats: f32, value: f32| {
        points.push(AutomationPoint {
            id: points.len() as u64 + 1,
            time_beats,
            value,
            tension: 0.0,
        });
    };
    push(&mut points, 0.0, pre_take_percent);
    let mut last = pre_take_percent;
    for &(beat, value) in samples {
        if value == last {
            continue;
        }
        let t = ((beat - clip_start_beat) as f32).clamp(0.0, len);
        let prev_t = points.last().map_or(0.0, |p| p.time_beats);
        if t <= prev_t {
            // Two changes on one instant: the later one wins.
            if let Some(p) = points.last_mut() {
                p.value = value;
            }
        } else {
            if t - HOLD_BEATS > prev_t {
                push(&mut points, t - HOLD_BEATS, last);
            }
            push(&mut points, t, value);
        }
        last = value;
    }
    if points.last().is_some_and(|p| p.time_beats < len) {
        push(&mut points, len, last);
    }
    points
}

/// `samples` in recording order as one time-ordered list. A drop in the
/// beat starts a new loop pass; where a later pass moved the knob (from its
/// first sample to its last) the earlier passes' samples are dropped, so
/// the later pass wins over its span and the earlier ones stand elsewhere.
fn later_pass_wins(samples: &[(f64, f32)]) -> Vec<(f64, f32)> {
    let mut merged: Vec<(f64, f32)> = Vec::with_capacity(samples.len());
    let mut pass_start = 0;
    let mut pass: Vec<(f64, f32)> = Vec::new();
    let flush = |merged: &mut Vec<(f64, f32)>, pass: &mut Vec<(f64, f32)>| {
        if let (Some(first), Some(last)) = (pass.first(), pass.last()) {
            let (from, to) = (first.0, last.0);
            merged.retain(|&(beat, _)| beat < from || beat > to);
            merged.append(pass);
            merged.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
    };
    for (i, &sample) in samples.iter().enumerate() {
        if i > pass_start && sample.0 < samples[i - 1].0 {
            flush(&mut merged, &mut pass);
            pass_start = i;
        }
        pass.push(sample);
    }
    flush(&mut merged, &mut pass);
    merged
}

/// A placed instance as `replace_span` sees it: its library clip's length
/// already folded into `length`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SpanInstance {
    pub id: u64,
    pub clip_id: u64,
    pub start: f32,
    pub trim_start: f32,
    pub length: f32,
}

/// What to do to one placement so a recording owns `[start, end)`. The
/// library clip is never touched: other placements share it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SpanEdit {
    Remove(u64),
    /// The placement becomes this window of its clip.
    Set {
        id: u64,
        start: f32,
        trim_start: f32,
        length: f32,
    },
    /// A new placement of `clip_id`: the part of an instance that
    /// reached past both ends of the span.
    Add {
        clip_id: u64,
        start: f32,
        trim_start: f32,
        length: f32,
    },
}

/// The edits that clear `[start, end)` of a lane: placements inside it are
/// removed, one overlapping an edge is shortened to the part outside, and
/// one covering the whole span is cut in two.
pub(crate) fn replace_span(instances: &[SpanInstance], start: f32, end: f32) -> Vec<SpanEdit> {
    let mut edits = Vec::new();
    for inst in instances {
        let (s, e) = (inst.start, inst.start + inst.length);
        if e <= start || s >= end {
            continue;
        }
        let keeps_left = s < start;
        let keeps_right = e > end;
        let right = (end, inst.trim_start + (end - s), e - end);
        match (keeps_left, keeps_right) {
            (false, false) => edits.push(SpanEdit::Remove(inst.id)),
            (true, _) => {
                edits.push(SpanEdit::Set {
                    id: inst.id,
                    start: s,
                    trim_start: inst.trim_start,
                    length: start - s,
                });
                if keeps_right {
                    edits.push(SpanEdit::Add {
                        clip_id: inst.clip_id,
                        start: right.0,
                        trim_start: right.1,
                        length: right.2,
                    });
                }
            }
            (false, true) => edits.push(SpanEdit::Set {
                id: inst.id,
                start: right.0,
                trim_start: right.1,
                length: right.2,
            }),
        }
    }
    edits
}

/// How far before a recorded change its hold point sits: one 960th of a beat.
const HOLD_BEATS: f32 = 1.0 / 960.0;

/// One placed automation clip, resolved to absolute time; rebuilt every
/// frame.
#[derive(Clone, Debug)]
pub(crate) struct PlacedAutomationClip {
    pub start_beats: f32,
    pub length_beats: f32,
    /// The song beat the points' time 0 sits at: the placement's start less
    /// its trim, so a placement shares its library clip's points as they are.
    pub origin_beats: f32,
    /// Sorted, relative to `origin_beats`; shared with the library clip
    /// (`AutomationLibraryClip::points_for`) and across a lane's targets.
    pub points: Arc<[AutomationPoint]>,
    /// The crossfade ramps where this clip overlaps another on its lane
    /// (`blend`), set by `PlacedAutomationTrack::new`; 0 for a clip nothing
    /// overlaps.
    pub fade_in_beats: f32,
    pub fade_out_beats: f32,
}

impl PartialEq for PlacedAutomationClip {
    /// Shared points compare by pointer first: a lane resolved every frame
    /// is compared with the last one, and its clips hand out the same `Arc`
    /// while they are unchanged.
    fn eq(&self, other: &Self) -> bool {
        self.start_beats == other.start_beats
            && self.length_beats == other.length_beats
            && self.origin_beats == other.origin_beats
            && self.fade_in_beats == other.fade_in_beats
            && self.fade_out_beats == other.fade_out_beats
            && (Arc::ptr_eq(&self.points, &other.points) || self.points == other.points)
    }
}

impl PlacedAutomationClip {
    #[cfg(test)]
    /// A clip whose points are at song beats, nothing overlapping it (its
    /// ramps are set by the track that holds it).
    pub(crate) fn new(
        start_beats: f32,
        length_beats: f32,
        points: impl Into<Arc<[AutomationPoint]>>,
    ) -> Self {
        Self::placed(start_beats, 0.0, length_beats, points.into())
    }

    /// A placement at `start_beats` trimmed by `trim_beats` of a clip whose
    /// `points` are clip-relative.
    pub(crate) fn placed(
        start_beats: f32,
        trim_beats: f32,
        length_beats: f32,
        points: Arc<[AutomationPoint]>,
    ) -> Self {
        Self {
            start_beats,
            length_beats,
            origin_beats: start_beats - trim_beats,
            points,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
        }
    }

    fn end_beats(&self) -> f32 {
        self.start_beats + self.length_beats
    }

    /// The curve's value at song beat `time_beats`.
    fn value_at(&self, time_beats: f32) -> Option<f32> {
        evaluate_curve(&self.points, time_beats - self.origin_beats)
    }

    /// The blend weight at `time_beats` (see `blend`).
    fn weight(&self, time_beats: f32) -> f32 {
        blend::weight(
            self.start_beats,
            self.end_beats(),
            blend::Fades {
                fade_in: self.fade_in_beats,
                fade_out: self.fade_out_beats,
            },
            time_beats,
        )
    }
}

/// One Automation track as the audio thread sees it: the clips of one mode on one lane for
/// one target (a lane holding three modes publishes three of these).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PlacedAutomationTrack {
    pub target: Option<ParameterId>,
    /// Absolute lanes crossfade, hold and lead in (`evaluate_lane`); Add and Multiply
    /// lanes are evaluated clip by clip (`modes`).
    pub mode: ClipMode,
    pub clips: Vec<PlacedAutomationClip>,
}

impl PlacedAutomationTrack {
    /// A lane's clips in start order (ties keep their order), each with the
    /// crossfade ramps its overlaps give it. The one constructor the
    /// resolvers use, so the ramps are worked out on the GUI thread and the
    /// audio thread only reads them.
    pub(crate) fn new(target: Option<ParameterId>, mut clips: Vec<PlacedAutomationClip>) -> Self {
        clips.sort_by(|a, b| a.start_beats.total_cmp(&b.start_beats));
        let spans: Vec<(f32, f32)> = clips
            .iter()
            .map(|c| (c.start_beats, c.end_beats()))
            .collect();
        for (clip, fades) in clips.iter_mut().zip(blend::overlap_fades(&spans)) {
            clip.fade_in_beats = fades.fade_in;
            clip.fade_out_beats = fades.fade_out;
        }
        Self {
            target,
            mode: ClipMode::Absolute,
            clips,
        }
    }

    /// The same clips as the lane of `mode`.
    pub(crate) fn with_mode(mut self, mode: ClipMode) -> Self {
        self.mode = mode;
        self
    }

    /// The same lane for another target (a multi-target lane fans out).
    pub(crate) fn with_target(&self, target: Option<ParameterId>) -> Self {
        Self {
            target,
            mode: self.mode,
            clips: self.clips.clone(),
        }
    }
}

/// One clip-bound automation lane, resolved to absolute time: which
/// track's instrument gets the MIDI message and which MIDI target.
/// `track.target` is unused here.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlacedMidiAutomation {
    pub track_id: u64,
    pub target: crate::midi_clip::MidiAutomationTarget,
    pub track: PlacedAutomationTrack,
}

/// The track's value at `time_beats`, or `None` if no clip has covered
/// any earlier position. Inside a clip its curve wins; where clips overlap
/// the lane crossfades between them (`blend`): the weighted mean of every
/// covering clip's value, and the latest-starting covering clip where every
/// weight is 0. Between clips the last automated value holds.
pub(crate) fn evaluate_track(track: &PlacedAutomationTrack, time_beats: f32) -> Option<f32> {
    let (mut weighted, mut total) = (0.0_f32, 0.0_f32);
    let mut latest = None;
    for clip in track
        .clips
        .iter()
        .filter(|c| time_beats >= c.start_beats && time_beats < c.end_beats())
    {
        latest = Some(clip);
        let weight = clip.weight(time_beats);
        if weight > 0.0 {
            if let Some(value) = clip.value_at(time_beats) {
                weighted += weight * value;
                total += weight;
            }
        }
    }
    if total > 0.0 {
        return Some(weighted / total);
    }
    if let Some(clip) = latest {
        return clip.value_at(time_beats);
    }
    // The value the most recently ended clip held at its own end; a
    // trimmed placement ends before its last point, so evaluate there
    // rather than reading the last point.
    track
        .clips
        .iter()
        .filter(|c| c.end_beats() <= time_beats)
        .max_by(|a, b| a.end_beats().total_cmp(&b.end_beats()))
        .and_then(|c| c.value_at(c.end_beats()))
}

/// An Automation track's value at `time_beats`: [`evaluate_track`], and before the first
/// clip the value that clip starts on, so the target is automated from the song's start
/// (Bram, 2026-11-02). Clip-bound MIDI lanes keep [`evaluate_track`]: a MIDI clip's own
/// controllers say nothing before the clip.
pub(crate) fn evaluate_lane(track: &PlacedAutomationTrack, time_beats: f32) -> Option<f32> {
    evaluate_track(track, time_beats).or_else(|| lead_in_value(track))
}

/// The value an Automation track holds before its first clip: that clip's value at its
/// own start (`clips` are in start order). Shared by playback and the lane's drawing.
pub(crate) fn lead_in_value(track: &PlacedAutomationTrack) -> Option<f32> {
    let first = track.clips.first()?;
    first.value_at(first.start_beats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_points_thins_repeats_and_adds_hold_points() {
        // Clip starts on song beat 4; the value is 10 before the take.
        let samples = [(5.0, 10.0), (6.0, 20.0), (6.5, 20.0), (7.0, 30.0)];
        let points = record_points(4.0, 8.0, 10.0, &samples);
        let got: Vec<(f32, f32)> = points.iter().map(|p| (p.time_beats, p.value)).collect();
        let hold = 1.0 / 960.0;
        assert_eq!(
            got,
            vec![
                (0.0, 10.0),
                (2.0 - hold, 10.0),
                (2.0, 20.0),
                (3.0 - hold, 20.0),
                (3.0, 30.0),
                (8.0, 30.0),
            ]
        );
        assert!(points.iter().all(|p| p.tension == 0.0));
    }

    #[test]
    fn record_points_keeps_the_library_invariant() {
        // No samples at all, a sample at the very start and one past the end.
        for samples in [
            vec![],
            vec![(0.0, 50.0)],
            vec![(0.0, 40.0), (0.0, 60.0), (99.0, 80.0)],
        ] {
            let points = record_points(0.0, 4.0, 50.0, &samples);
            assert!(points.len() >= 2);
            assert_eq!(points[0].time_beats, 0.0);
            assert_eq!(points.last().unwrap().time_beats, 4.0);
            assert!(points.windows(2).all(|w| w[0].time_beats < w[1].time_beats));
            let ids: std::collections::HashSet<u64> = points.iter().map(|p| p.id).collect();
            assert_eq!(ids.len(), points.len());
        }
    }

    fn timed(samples: &[(f64, f32)], pre: f32) -> Vec<(f32, f32)> {
        record_points(0.0, 8.0, pre, samples)
            .iter()
            .map(|p| (p.time_beats, p.value))
            .collect()
    }

    #[test]
    fn points_land_at_song_beats() {
        // The clip starts on bar 2 (song beat 4): a move at song beat 5.5
        // sits 1.5 beats into it.
        let points = record_points(4.0, 4.0, 0.0, &[(5.5, 40.0)]);
        assert!(points
            .iter()
            .any(|p| p.time_beats == 1.5 && p.value == 40.0));
    }

    #[test]
    fn hold_points_make_steps() {
        let got = timed(&[(2.0, 80.0)], 20.0);
        let hold = 1.0 / 960.0;
        assert_eq!(
            got,
            vec![(0.0, 20.0), (2.0 - hold, 20.0), (2.0, 80.0), (8.0, 80.0)]
        );
    }

    #[test]
    fn thinning_drops_exact_repeats_only() {
        let got = timed(&[(1.0, 50.0), (2.0, 50.0), (3.0, 50.5), (4.0, 50.5)], 50.0);
        let values: Vec<f32> = got.iter().map(|p| p.1).collect();
        assert_eq!(values, vec![50.0, 50.0, 50.5, 50.5], "{got:?}");
    }

    #[test]
    fn clip_has_leading_pre_take_and_trailing_points() {
        let got = timed(&[(3.0, 70.0)], 10.0);
        assert_eq!(got.first(), Some(&(0.0, 10.0)));
        assert_eq!(got.last(), Some(&(8.0, 70.0)));
    }

    #[test]
    fn pass_two_wins_over_its_span() {
        // Pass one moves at beats 1, 3 and 5; pass two (the beat drops back)
        // moves at 2 and 4. Pass one's move at 3 lies inside pass two's
        // span and goes; the ones at 1 and 5 stay.
        let got = timed(
            &[
                (1.0, 10.0),
                (3.0, 30.0),
                (5.0, 50.0),
                (2.0, 20.0),
                (4.0, 40.0),
            ],
            0.0,
        );
        let at = |t: f32| got.iter().find(|p| p.0 == t).map(|p| p.1);
        assert_eq!(at(1.0), Some(10.0));
        assert_eq!(at(2.0), Some(20.0));
        assert_eq!(at(3.0), None, "pass one's move under pass two is gone");
        assert_eq!(at(4.0), Some(40.0));
        assert_eq!(at(5.0), Some(50.0));
        assert!(got.windows(2).all(|w| w[0].0 < w[1].0));
    }

    fn inst(id: u64, start: f32, length: f32) -> SpanInstance {
        SpanInstance {
            id,
            clip_id: 100 + id,
            start,
            trim_start: 0.0,
            length,
        }
    }

    #[test]
    fn replace_removes_inside_and_trims_edges() {
        let edits = replace_span(
            &[
                inst(1, 0.0, 4.0),
                inst(2, 6.0, 2.0),
                inst(3, 9.0, 4.0),
                inst(4, 20.0, 4.0),
            ],
            4.0,
            10.0,
        );
        assert_eq!(
            edits,
            vec![
                SpanEdit::Remove(2),
                SpanEdit::Set {
                    id: 3,
                    start: 10.0,
                    trim_start: 1.0,
                    length: 3.0
                },
            ],
            "instance 1 ends at the span, 4 starts after it"
        );
        let cut = replace_span(&[inst(1, 0.0, 12.0)], 4.0, 8.0);
        assert_eq!(
            cut,
            vec![
                SpanEdit::Set {
                    id: 1,
                    start: 0.0,
                    trim_start: 0.0,
                    length: 4.0
                },
                SpanEdit::Add {
                    clip_id: 101,
                    start: 8.0,
                    trim_start: 8.0,
                    length: 4.0
                },
            ]
        );
    }

    fn point(id: u64, time_beats: f32, value: f32, tension: f32) -> AutomationPoint {
        AutomationPoint {
            id,
            time_beats,
            value,
            tension,
        }
    }

    fn placed(
        start_beats: f32,
        length_beats: f32,
        points: Vec<AutomationPoint>,
    ) -> PlacedAutomationClip {
        PlacedAutomationClip::new(start_beats, length_beats, points)
    }

    /// A placement trimmed short of its last point holds the curve's
    /// value at its own end, not the last point's.
    #[test]
    fn hold_after_a_trimmed_clip_is_the_value_at_its_end() {
        let track = PlacedAutomationTrack {
            mode: Default::default(),
            target: None,
            // Points 0 % at beat 0, 100 % at beat 8; the window ends at 4.
            clips: vec![placed(
                0.0,
                4.0,
                vec![point(1, 0.0, 0.0, 0.0), point(2, 8.0, 100.0, 0.0)],
            )],
        };
        let held = evaluate_track(&track, 6.0).unwrap();
        assert!((held - 50.0).abs() < 0.01, "held {held}");
    }

    #[test]
    fn before_any_clip_is_unevaluated() {
        let track = PlacedAutomationTrack {
            mode: Default::default(),
            target: None,
            clips: vec![placed(4.0, 4.0, vec![point(1, 4.0, 50.0, 0.0)])],
        };
        assert_eq!(evaluate_track(&track, 0.0), None);
    }

    #[test]
    fn zero_tension_interpolates_linearly() {
        let clip = placed(
            0.0,
            4.0,
            vec![point(1, 0.0, 0.0, 0.0), point(2, 4.0, 100.0, 0.0)],
        );
        let track = PlacedAutomationTrack {
            mode: Default::default(),
            target: None,
            clips: vec![clip],
        };
        assert_eq!(evaluate_track(&track, 0.0), Some(0.0));
        assert_eq!(evaluate_track(&track, 2.0), Some(50.0));
        assert!((evaluate_track(&track, 3.999).unwrap() - 99.975).abs() < 0.01);
    }

    #[test]
    fn positive_tension_holds_low_before_rising() {
        // Positive tension warps below linear mid-span.
        let clip = placed(
            0.0,
            4.0,
            vec![point(1, 0.0, 0.0, 1.0), point(2, 4.0, 100.0, 0.0)],
        );
        let track = PlacedAutomationTrack {
            mode: Default::default(),
            target: None,
            clips: vec![clip],
        };
        let mid = evaluate_track(&track, 2.0).unwrap();
        assert!(
            mid < 50.0,
            "expected positive tension to hold below the linear midpoint, got {mid}"
        );
    }

    #[test]
    fn negative_tension_rises_above_linear_early() {
        let clip = placed(
            0.0,
            4.0,
            vec![point(1, 0.0, 0.0, -1.0), point(2, 4.0, 100.0, 0.0)],
        );
        let track = PlacedAutomationTrack {
            mode: Default::default(),
            target: None,
            clips: vec![clip],
        };
        let mid = evaluate_track(&track, 2.0).unwrap();
        assert!(
            mid > 50.0,
            "expected negative tension to rise above the linear midpoint, got {mid}"
        );
    }

    #[test]
    fn curve_endpoints_are_exact_regardless_of_tension() {
        for tension in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            let clip = placed(
                0.0,
                4.0,
                vec![point(1, 0.0, 10.0, tension), point(2, 4.0, 90.0, 0.0)],
            );
            let track = PlacedAutomationTrack {
                mode: Default::default(),
                target: None,
                clips: vec![clip],
            };
            assert_eq!(evaluate_track(&track, 0.0), Some(10.0), "tension {tension}");
            assert_eq!(evaluate_track(&track, 4.0), Some(90.0), "tension {tension}");
            // Just shy of the endpoint, how close the value gets varies by
            // tension (the new formula is steeper at the extremes than the
            // old quadratic warp) -- boundedness is the real invariant.
            let near_end = evaluate_track(&track, 3.999).unwrap();
            assert!(
                (10.0..=90.0).contains(&near_end),
                "tension {tension}: {near_end} outside [10, 90]"
            );
        }
    }

    #[test]
    fn single_point_clip_holds_that_one_value_for_its_whole_duration() {
        let clip = placed(0.0, 4.0, vec![point(1, 0.0, 70.0, 0.0)]);
        let track = PlacedAutomationTrack {
            mode: Default::default(),
            target: None,
            clips: vec![clip],
        };
        assert_eq!(evaluate_track(&track, 0.0), Some(70.0));
        assert_eq!(evaluate_track(&track, 2.0), Some(70.0));
    }

    #[test]
    fn hold_after_a_clip_ends_uses_its_last_point_rather_than_snapping() {
        let clip = placed(
            0.0,
            4.0,
            vec![point(1, 0.0, 0.0, 0.0), point(2, 4.0, 90.0, 0.0)],
        );
        let track = PlacedAutomationTrack {
            mode: Default::default(),
            target: None,
            clips: vec![clip],
        };
        assert_eq!(evaluate_track(&track, 4.0), Some(90.0));
        assert_eq!(evaluate_track(&track, 100.0), Some(90.0));
    }

    #[test]
    fn a_later_clip_takes_over_from_the_earlier_ones_hold() {
        let early = placed(
            0.0,
            2.0,
            vec![point(1, 0.0, 10.0, 0.0), point(2, 2.0, 10.0, 0.0)],
        );
        let later = placed(
            8.0,
            2.0,
            vec![point(3, 8.0, 90.0, 0.0), point(4, 10.0, 90.0, 0.0)],
        );
        let track = PlacedAutomationTrack {
            mode: Default::default(),
            target: None,
            clips: vec![early, later],
        };
        assert_eq!(evaluate_track(&track, 5.0), Some(10.0));
        assert_eq!(evaluate_track(&track, 8.5), Some(90.0));
    }

    #[test]
    fn a_multi_point_curve_never_jumps_between_segments() {
        // A 3-point curve must have no discontinuity at the shared point.
        let clip = placed(
            0.0,
            8.0,
            vec![
                point(1, 0.0, 0.0, 0.6),
                point(2, 4.0, 80.0, -0.4),
                point(3, 8.0, 20.0, 0.0),
            ],
        );
        let track = PlacedAutomationTrack {
            mode: Default::default(),
            target: None,
            clips: vec![clip],
        };
        let mut prev = evaluate_track(&track, 0.0).unwrap();
        let mut max_step = 0.0_f32;
        let mut t = 0.01_f32;
        while t < 8.0 {
            let v = evaluate_track(&track, t).unwrap();
            max_step = max_step.max((v - prev).abs());
            prev = v;
            t += 0.01;
        }
        assert!(max_step < 2.0, "expected a smooth curve with no discontinuity, got a max per-sample step of {max_step}");
    }

    // Overlapping clips on one lane crossfade (`blend`).

    /// A clip holding `value` for its whole span.
    fn flat(start: f32, length: f32, value: f32) -> PlacedAutomationClip {
        placed(
            start,
            length,
            vec![
                point(1, start, value, 0.0),
                point(2, start + length, value, 0.0),
            ],
        )
    }

    fn lane(clips: Vec<PlacedAutomationClip>) -> PlacedAutomationTrack {
        PlacedAutomationTrack::new(None, clips)
    }

    fn at(track: &PlacedAutomationTrack, t: f32) -> f32 {
        evaluate_track(track, t).unwrap()
    }

    #[test]
    fn two_overlapping_clips_cross_linearly_from_the_earlier_value_to_the_later() {
        let track = lane(vec![flat(0.0, 4.0, 0.0), flat(2.0, 4.0, 100.0)]);
        assert_eq!(at(&track, 1.0), 0.0);
        assert_eq!(
            at(&track, 2.0),
            0.0,
            "the earlier clip's value at the overlap start"
        );
        assert!((at(&track, 2.5) - 25.0).abs() < 1e-4);
        assert!((at(&track, 3.0) - 50.0).abs() < 1e-4);
        assert!(
            (at(&track, 3.9999) - 100.0).abs() < 0.01,
            "the later clip's at its end"
        );
        assert_eq!(at(&track, 5.0), 100.0);
    }

    #[test]
    fn the_crossfade_does_not_depend_on_the_order_the_clips_were_given_in() {
        let a = lane(vec![flat(0.0, 4.0, 0.0), flat(2.0, 4.0, 100.0)]);
        let b = lane(vec![flat(2.0, 4.0, 100.0), flat(0.0, 4.0, 0.0)]);
        for t in [0.5, 2.0, 2.7, 3.3, 5.0] {
            assert_eq!(at(&a, t), at(&b, t), "at {t}");
        }
    }

    #[test]
    fn three_chained_clips_cross_at_each_joint() {
        let track = lane(vec![
            flat(0.0, 4.0, 0.0),
            flat(3.0, 4.0, 100.0),
            flat(6.0, 4.0, 0.0),
        ]);
        assert!((at(&track, 3.5) - 50.0).abs() < 1e-4);
        assert_eq!(at(&track, 5.0), 100.0);
        assert!((at(&track, 6.5) - 50.0).abs() < 1e-4);
        assert_eq!(at(&track, 8.0), 0.0);
    }

    #[test]
    fn five_chained_clips_never_jump() {
        let clips = (0..5)
            .map(|i| flat(i as f32 * 3.0, 4.0, if i % 2 == 0 { 0.0 } else { 100.0 }))
            .collect();
        let track = lane(clips);
        let mut prev = at(&track, 0.0);
        let mut t = 0.001;
        while t < 15.99 {
            let v = at(&track, t);
            assert!((0.0..=100.0).contains(&v), "{v} at {t}");
            assert!(
                (v - prev).abs() < 0.2,
                "a jump of {} at {t}",
                (v - prev).abs()
            );
            prev = v;
            t += 0.001;
        }
        assert!(
            (at(&track, 3.5) - 50.0).abs() < 1e-3,
            "mid-way through the first joint"
        );
    }

    #[test]
    fn a_clip_inside_another_blends_in_and_back_out_of_the_outer_one() {
        let track = lane(vec![flat(0.0, 8.0, 0.0), flat(2.0, 2.0, 100.0)]);
        assert_eq!(
            at(&track, 2.0),
            0.0,
            "continuous where the inner clip starts"
        );
        assert!(at(&track, 3.0) > 10.0 && at(&track, 3.0) < 30.0);
        assert!((at(&track, 3.9999) - 0.0).abs() < 0.01, "and where it ends");
        assert_eq!(at(&track, 5.0), 0.0);
    }

    #[test]
    fn clips_with_equal_spans_start_on_the_first_and_end_on_the_second() {
        let track = lane(vec![flat(0.0, 4.0, 0.0), flat(0.0, 4.0, 100.0)]);
        assert_eq!(at(&track, 0.0), 0.0);
        assert!((at(&track, 2.0) - 50.0).abs() < 1e-4);
        assert!((at(&track, 3.9999) - 100.0).abs() < 0.01);
        assert_eq!(
            at(&track, 4.0),
            100.0,
            "and the hold after continues from there"
        );
    }

    #[test]
    fn clips_that_only_touch_keep_the_step_between_them() {
        let track = lane(vec![flat(0.0, 4.0, 0.0), flat(4.0, 4.0, 100.0)]);
        assert_eq!(at(&track, 3.9999), 0.0);
        assert_eq!(at(&track, 4.0), 100.0);
    }

    #[test]
    fn where_every_weight_is_zero_the_latest_covering_clip_wins() {
        let mut clip = flat(0.0, 4.0, 70.0);
        clip.fade_in_beats = 2.0;
        let track = PlacedAutomationTrack {
            mode: Default::default(),
            target: None,
            clips: vec![clip],
        };
        assert_eq!(
            at(&track, 0.0),
            70.0,
            "weight 0 at its own start, still its value"
        );
    }

    #[test]
    fn a_multi_target_lane_shares_the_ramps() {
        let base = lane(vec![flat(0.0, 4.0, 0.0), flat(2.0, 4.0, 100.0)]);
        let other = base.with_target(Some(crate::parameters::ParameterId::PluginParam(
            crate::parameters::ParameterOwner::TrackStrip(1),
            0,
        )));
        assert_eq!(other.clips, base.clips);
        assert_eq!(at(&other, 3.0), at(&base, 3.0));
    }

    /// Before its first clip an Automation track holds the value that clip starts on; a
    /// clip-bound lane (`evaluate_track`) still says nothing there.
    #[test]
    fn before_the_first_clip_the_lane_holds_its_first_value() {
        let track = PlacedAutomationTrack::new(
            None,
            vec![
                placed(
                    8.0,
                    4.0,
                    vec![point(1, 0.0, 30.0, 0.0), point(2, 4.0, 70.0, 0.0)],
                ),
                placed(16.0, 4.0, vec![point(3, 0.0, 90.0, 0.0)]),
            ],
        );
        assert_eq!(evaluate_track(&track, 2.0), None);
        assert_eq!(evaluate_lane(&track, 0.0), Some(30.0));
        assert_eq!(evaluate_lane(&track, 7.9), Some(30.0));
        assert_eq!(evaluate_lane(&track, 10.0), evaluate_track(&track, 10.0));
        assert_eq!(evaluate_lane(&track, 14.0), Some(70.0));
        assert_eq!(
            evaluate_lane(&PlacedAutomationTrack::new(None, vec![]), 0.0),
            None
        );
    }
}
