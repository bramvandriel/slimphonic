//! The clip-placement operations every kind shares, generic over
//! `PlacedClip`: move (within or across tracks), remove, and finishing a
//! Ctrl+drag duplicate. `app_midi.rs`, `app_samples.rs` and
//! `app_automation.rs` keep their kind-named entry points as one-line
//! wrappers that pick the track's list, so callers and tests read as
//! before while the behaviour lives here once.
//!
//! Also the kind-agnostic layer the Tracks pane's lane clicks use:
//! `ClipLibraries` (hit-test and name lookup for any `ClipKind`) and
//! `stamp_clips`/`remove_clip_instance`/`finish_duplicate_clip_instance`,
//! each one `match` that picks the kind's own entry point.

use crate::app_state::new_id;
use crate::automation::AutomationLibraryClip;
use crate::clip_placement::{
    resize_placement, resize_placement_on_map, InstanceDragState, PlacedClip, Placement,
};
use crate::lane_owner::LaneOwner;
use crate::midi_clip::MidiClip;
use crate::name_color;
use crate::track_selection::ClickMods;
use crate::ui::tracks::hit_test_body;
use crate::{
    AutomationClipInstance, ClipKind, ClipRef, MidiClipInstance, SampleClipInstance,
    SampleLibraryClip, SlimphonicApp, Track, TrackKind,
};
use eframe::egui::Color32;

/// A library clip's colour: from its name unless the user picked one
/// ("Change color"), which every placement of it then follows. Every clip
/// kind implements this, so whether a kind has a colour of its own is
/// decided here once (`HAS_OWN_COLOR`), not per menu or drawing site.
pub(crate) trait ClipColor {
    /// False for a kind drawn in its track's colour instead (a MIDI
    /// clip): it stores no pick and offers no "Change color".
    const HAS_OWN_COLOR: bool;
    fn clip_id(&self) -> u64;
    fn clip_name(&self) -> &str;
    fn color_override(&self) -> Option<Color32>;
    fn set_color_override(&mut self, color: Option<Color32>);

    /// The colour its placements are drawn in.
    fn color(&self) -> Color32 {
        self.color_override()
            .unwrap_or_else(|| name_color::color_for_name(self.clip_name()))
    }
}

impl ClipColor for SampleLibraryClip {
    const HAS_OWN_COLOR: bool = true;
    fn clip_id(&self) -> u64 {
        self.id
    }
    fn clip_name(&self) -> &str {
        &self.name
    }
    fn color_override(&self) -> Option<Color32> {
        self.color_override
    }
    fn set_color_override(&mut self, color: Option<Color32>) {
        self.color_override = color;
    }
}

impl ClipColor for MidiClip {
    const HAS_OWN_COLOR: bool = false;
    fn clip_id(&self) -> u64 {
        self.id
    }
    fn clip_name(&self) -> &str {
        &self.name
    }
    fn color_override(&self) -> Option<Color32> {
        None
    }
    fn set_color_override(&mut self, _color: Option<Color32>) {}
}

/// `clip`'s colour and whether the user picked it, if its kind has one.
fn own_color_of<C: ClipColor>(list: &[C], id: u64) -> Option<(Color32, bool)> {
    if !C::HAS_OWN_COLOR {
        return None;
    }
    let clip = list.iter().find(|c| c.clip_id() == id)?;
    Some((clip.color(), clip.color_override().is_some()))
}

/// Clip `id`'s current pick (`Some(None)` = its name colour); `None` for
/// no such clip or a kind without its own colour.
fn override_of<C: ClipColor>(list: &[C], id: u64) -> Option<Option<Color32>> {
    if !C::HAS_OWN_COLOR {
        return None;
    }
    list.iter()
        .find(|c| c.clip_id() == id)
        .map(|c| c.color_override())
}

/// Sets (`Some`) or clears (`None`) the pick on clip `id`.
fn set_color_of<C: ClipColor>(list: &mut [C], id: u64, color: Option<Color32>) {
    if let Some(clip) = list.iter_mut().find(|c| c.clip_id() == id) {
        clip.set_color_override(color);
    }
}

impl ClipRef {
    pub(crate) fn kind(self) -> ClipKind {
        match self {
            ClipRef::Midi(_) => ClipKind::Midi,
            ClipRef::Sample(_) => ClipKind::Sample,
            ClipRef::Automation(_) => ClipKind::Automation,
        }
    }
}

impl Track {
    /// The one clip kind this track's lane places.
    pub(crate) fn lane_clip_kind(&self) -> ClipKind {
        if self.kind == TrackKind::Automation {
            ClipKind::Automation
        } else if self.kind.supports_sample_clips() {
            ClipKind::Sample
        } else {
            ClipKind::Midi
        }
    }

    /// The ids of the placements of `kind` on this lane.
    pub(crate) fn clip_ids(&self, kind: ClipKind) -> Vec<u64> {
        match kind {
            ClipKind::Midi => self.midi_instances.iter().map(|c| c.id).collect(),
            ClipKind::Sample => self.sample_instances.iter().map(|c| c.id).collect(),
            ClipKind::Automation => self.automation_instances.iter().map(|c| c.id).collect(),
        }
    }

    /// The library clip placement `id` of `kind` places.
    pub(crate) fn placed_clip(&self, kind: ClipKind, id: u64) -> Option<ClipRef> {
        match kind {
            ClipKind::Midi => self
                .midi_instances
                .iter()
                .find(|c| c.id == id)
                .map(|c| ClipRef::Midi(c.midi_id)),
            ClipKind::Sample => self
                .sample_instances
                .iter()
                .find(|c| c.id == id)
                .map(|c| ClipRef::Sample(c.sample_id)),
            ClipKind::Automation => self
                .automation_instances
                .iter()
                .find(|c| c.id == id)
                .map(|c| ClipRef::Automation(c.clip_id)),
        }
    }

    /// A clone of one placement, for a Ctrl+drag duplicate.
    pub(crate) fn clip_instance_copy(&self, kind: ClipKind, id: u64) -> Option<ClipInstanceCopy> {
        match kind {
            ClipKind::Midi => {
                let inst = self.midi_instances.iter().find(|c| c.id == id)?;
                Some(ClipInstanceCopy::Midi(inst.clone()))
            }
            ClipKind::Sample => {
                let inst = self.sample_instances.iter().find(|c| c.id == id)?;
                Some(ClipInstanceCopy::Sample(inst.clone()))
            }
            ClipKind::Automation => {
                let inst = self.automation_instances.iter().find(|c| c.id == id)?;
                Some(ClipInstanceCopy::Automation(inst.clone()))
            }
        }
    }

    /// Puts `parts` (one kind) in the lane's list where placement `old_id` stands, so the
    /// stacking order (the list's order, for sample clips) is kept.
    fn splice_instance_copies(&mut self, old_id: u64, parts: Vec<ClipInstanceCopy>) {
        use ClipInstanceCopy as C;
        match parts.first() {
            Some(C::Midi(_)) => splice_by_id(
                &mut self.midi_instances,
                old_id,
                parts.into_iter().filter_map(|p| match p {
                    C::Midi(c) => Some(c),
                    _ => None,
                }),
            ),
            Some(C::Sample(_)) => splice_by_id(
                &mut self.sample_instances,
                old_id,
                parts.into_iter().filter_map(|p| match p {
                    C::Sample(c) => Some(c),
                    _ => None,
                }),
            ),
            Some(C::Automation(_)) => splice_by_id(
                &mut self.automation_instances,
                old_id,
                parts.into_iter().filter_map(|p| match p {
                    C::Automation(c) => Some(c),
                    _ => None,
                }),
            ),
            None => {}
        }
    }
}

fn splice_by_id<T: PlacedClip>(list: &mut Vec<T>, old_id: u64, parts: impl Iterator<Item = T>) {
    if let Some(at) = list.iter().position(|c| c.id() == old_id) {
        list.splice(at..=at, parts);
    }
}

/// Who holds a selected placement: a track (by id, not index, so a reorder can't retarget it)
/// or the tempo row, which is not a track.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SelectionOwner {
    Track(u64),
    TempoRow,
}

/// The placed clip a click on its lane selected: what Delete/Backspace removes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct SelectedClipInstance {
    pub owner: SelectionOwner,
    pub kind: ClipKind,
    pub instance_id: u64,
}

impl SelectedClipInstance {
    pub(crate) fn on_track(track_id: u64, kind: ClipKind, instance_id: u64) -> Self {
        Self {
            owner: SelectionOwner::Track(track_id),
            kind,
            instance_id,
        }
    }

    /// A placement on the tempo row (only automation clips sit there).
    pub(crate) fn on_tempo_row(instance_id: u64) -> Self {
        Self {
            owner: SelectionOwner::TempoRow,
            kind: ClipKind::Automation,
            instance_id,
        }
    }

    /// The id of the track holding it; `None` on the tempo row.
    pub(crate) fn track_id(&self) -> Option<u64> {
        match self.owner {
            SelectionOwner::Track(id) => Some(id),
            SelectionOwner::TempoRow => None,
        }
    }
}

/// One selected placement, resolved: where it sits, the selection entry, its placement.
pub(crate) type SelectedMember = (LaneOwner, SelectedClipInstance, Placement);

/// A drag of one placement out of a selection of several: the whole set
/// moves in time by one delta, each on its own track (or the tempo row).
#[derive(Clone, Debug)]
pub(crate) struct SetDragPlan {
    pub members: Vec<SelectedMember>,
    dragged_start: f32,
    /// The dragged clip's length: either of its edges snaps (`snapped_move`).
    dragged_len: f32,
    grab_offset_beats: f32,
}

impl SetDragPlan {
    /// The beats every member moves by with the cursor at `cursor_beat`:
    /// the dragged clip's snapped new start minus its old start (the rule
    /// of `move_placed_clip`), clamped so the earliest member stays at or
    /// after the song start.
    pub(crate) fn delta(
        &self,
        cursor_beat: f32,
        grid: crate::span_edit::SnapGrid,
        snap: bool,
    ) -> f32 {
        let new_start = crate::clip_placement::snapped_move(
            cursor_beat - self.grab_offset_beats,
            self.dragged_len,
            grid,
            snap,
        );
        self.delta_to_start(new_start)
    }

    /// The beats every member moves by when the dragged clip is to start at `new_start`
    /// (a drag the lane already snapped), clamped like [`Self::delta`].
    pub(crate) fn delta_to_start(&self, new_start: f32) -> f32 {
        let earliest = self
            .members
            .iter()
            .map(|m| m.2.start_beat)
            .fold(f32::INFINITY, f32::min);
        (new_start - self.dragged_start).max(-earliest)
    }
}

/// One frame of an edge trim a lane grabbed on a placement.
#[derive(Clone, Debug)]
pub(crate) struct ClipTrim {
    pub owner: LaneOwner,
    pub kind: ClipKind,
    pub state: InstanceDragState,
    /// The pointer's travel since the press; `None` on the press frame, which opens the undo
    /// step and fixes who trims along.
    pub pointer: Option<TrimPointer>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TrimPointer {
    pub delta_beats: f32,
    pub grid: crate::span_edit::SnapGrid,
    pub snap: bool,
}

/// The placements one edge trim moves, each with its geometry at the press: the trimmed
/// clip, and every other selected clip when it is one of the selection.
#[derive(Clone, Debug)]
pub(crate) struct ClipTrimPlan {
    members: Vec<(LaneOwner, ClipKind, InstanceDragState)>,
}

/// The clip on the cursor: its library clip, plus the placement a stamp repeats: the exact one
/// a click on a placement loaded it from (its trim and pinned length), or, from the Browser,
/// an untrimmed one that follows the clip.
#[derive(Clone)]
pub(crate) struct LoadedClip {
    pub clip: ClipRef,
    pub copy: ClipInstanceCopy,
}

impl LoadedClip {
    pub(crate) fn new(clip: ClipRef) -> Self {
        Self {
            clip,
            copy: ClipInstanceCopy::fresh(clip, 0.0),
        }
    }

    /// `clip` loaded by a click on its placement `copy` (a vanished one loads the natural form).
    pub(crate) fn from_placement(clip: ClipRef, copy: Option<ClipInstanceCopy>) -> Self {
        copy.map_or_else(|| Self::new(clip), |copy| Self { clip, copy })
    }
}

/// A Ctrl+drag's copy, made at the press: the pressed clip's copy, whose checkpoint its drop
/// joins, and the clip selection before the press, given back if the drop lands nowhere.
#[derive(Debug)]
pub(crate) struct DragCopy {
    pub(crate) copy: (ClipKind, u64),
    selection_before: crate::selection::IdSelection<SelectedClipInstance>,
    /// The history before the press made the copy: a copy let go nowhere is retracted to it.
    mark: crate::app_state::UndoMark,
}

/// A cloned placement of any kind, awaiting `finish_duplicate_clip_instance`.
#[derive(Clone)]
pub(crate) enum ClipInstanceCopy {
    Midi(MidiClipInstance),
    Sample(SampleClipInstance),
    Automation(AutomationClipInstance),
}

impl ClipInstanceCopy {
    fn as_placed(&self) -> &dyn PlacedClip {
        match self {
            Self::Midi(c) => c,
            Self::Sample(c) => c,
            Self::Automation(c) => c,
        }
    }

    fn as_placed_mut(&mut self) -> &mut dyn PlacedClip {
        match self {
            Self::Midi(c) => c,
            Self::Sample(c) => c,
            Self::Automation(c) => c,
        }
    }

    /// The one construction of a new placement: untrimmed, at `start_beat` (not below 0),
    /// following the clip's own length; the id is the placing function's to set.
    fn fresh(clip: ClipRef, start_beat: f32) -> Self {
        let placement = crate::clip_placement::Placement::at(start_beat.max(0.0));
        match clip {
            ClipRef::Midi(midi_id) => Self::Midi(MidiClipInstance {
                id: 0,
                midi_id,
                placement,
            }),
            ClipRef::Sample(sample_id) => Self::Sample(SampleClipInstance {
                id: 0,
                sample_id,
                placement,
                fade_in: Default::default(),
                fade_out: Default::default(),
                gain_db: 0.0,
                stretch: Default::default(),
            }),
            ClipRef::Automation(clip_id) => Self::Automation(AutomationClipInstance {
                id: 0,
                clip_id,
                placement,
            }),
        }
    }

    fn id(&self) -> u64 {
        self.as_placed().id()
    }

    pub(crate) fn start_beat(&self) -> f32 {
        self.as_placed().placement().start_beat
    }

    /// Moves the copy's placement `by` beats later.
    fn shift_start(&mut self, by: f32) {
        self.as_placed_mut().placement_mut().start_beat += by;
    }

    /// The length the lane draws, in map beats.
    pub(crate) fn drawn_length(&self, libs: &ClipLibraries) -> f32 {
        match self {
            Self::Midi(c) => c.effective_length(libs.midi, libs.beats_per_bar),
            Self::Sample(c) => c.length_beats(libs.sample, &libs.map),
            Self::Automation(c) => c.effective_length(libs.automation),
        }
    }

    /// The copy cut at `beat`: the left part (this id) with its right edge there and the right
    /// part (a new id) with its left edge there, each by the edge trim a drag makes (so a
    /// sample clip keeps its audio under a tempo change and a generated clip its zero trim).
    /// A sample's left part keeps the fade in and loses the fade out; the right the reverse.
    /// `None` when `beat` is not inside the clip or either trim would stop short of it (below
    /// the clip's minimum length).
    fn split_at(&self, beat: f32, libs: &ClipLibraries) -> Option<(Self, Self)> {
        use crate::clip_placement::InstanceDragKind;
        let start = self.start_beat();
        let drawn = self.drawn_length(libs);
        if beat <= start || beat >= start + drawn {
            return None;
        }
        let local = match self {
            Self::Sample(_) => libs
                .map
                .local_len_beats(f64::from(start), f64::from(start + drawn))
                as f32,
            _ => drawn,
        };
        let mut state = InstanceDragState::of_placement(
            self.id(),
            self.as_placed().placement(),
            InstanceDragKind::ResizeRight,
            local,
        );
        let min = match self {
            Self::Automation(c) => c.minimal_length(libs.automation, libs.beats_per_bar),
            _ => None,
        };
        state.min_length = min.unwrap_or(0.0);
        state.content_bounded = min.is_none();
        let grid = crate::span_edit::SnapGrid::new(1, crate::time_signature::TimeSignature::COMMON);
        let trim = |kind, delta| {
            let mut part = self.clone();
            let drag = InstanceDragState { kind, ..state };
            let p = part.as_placed_mut().placement_mut();
            match self {
                Self::Sample(_) => resize_placement_on_map(p, &drag, delta, grid, false, &libs.map),
                _ => resize_placement(p, &drag, delta, grid, false),
            }
            part
        };
        let mut left = trim(InstanceDragKind::ResizeRight, beat - (start + drawn));
        let mut right = trim(InstanceDragKind::ResizeLeft, beat - start);
        let landed = (left.start_beat() + left.drawn_length(libs) - beat).abs() < 1e-4
            && (right.start_beat() - beat).abs() < 1e-4;
        if !landed {
            return None;
        }
        right.as_placed_mut().set_id(new_id());
        if let (Self::Sample(l), Self::Sample(r)) = (&mut left, &mut right) {
            l.fade_out = Default::default();
            r.fade_in = Default::default();
        }
        Some((left, right))
    }
}

/// One clip on the Ctrl+C clipboard: the placement, and where it sat
/// relative to the block (earliest start, top-most row).
#[derive(Clone)]
pub(crate) struct ClipboardClip {
    pub kind: ClipKind,
    pub copy: ClipInstanceCopy,
    pub offset_beats: f32,
    pub row_offset: usize,
    /// The block's top-most source track, where a paste lands when no track
    /// is selected; `None` for a block of tempo-row clips only.
    pub top_track_id: Option<u64>,
}

impl ClipInstanceCopy {
    /// The library clip the copy places.
    fn clip_ref(&self) -> ClipRef {
        match self {
            Self::Midi(c) => ClipRef::Midi(c.midi_id),
            Self::Sample(c) => ClipRef::Sample(c.sample_id),
            Self::Automation(c) => ClipRef::Automation(c.clip_id),
        }
    }
}

/// Read-only view of the three clip libraries. Built from direct field
/// borrows, so it can live alongside the Tracks pane's `self.tracks.
/// iter_mut()` row loop, where a `&self` method call can't
/// (`StyleGuideAndTips.md` section 16).
pub(crate) struct ClipLibraries<'a> {
    pub midi: &'a [MidiClip],
    pub sample: &'a [SampleLibraryClip],
    pub automation: &'a [AutomationLibraryClip],
    pub beats_per_bar: f32,
    /// The song's tempo map: sample clips are drawn and hit-tested through it.
    pub map: crate::tempo_map::TempoMap,
    /// The clips placements wait for, with the resolver's reasons, for the stubs the lanes
    /// draw; empty wherever nothing is drawn.
    pub waiting: &'a [(ClipKind, u64, String)],
}

/// The Status bar's answer to an operation that needs a clip a placement waits for.
const NOT_THERE_YET: &str = "This clip is not there yet.";

/// `samples` (interleaved stereo) as a 32-bit float WAV in the song's samples folder `dir`
/// under `stem`, where a bake's file goes.
fn store_joined_file(
    dir: &std::path::Path,
    stem: &str,
    samples: &[f32],
    rate: u32,
) -> Result<std::path::PathBuf, String> {
    let tmp = dir.join(format!("join-{}.wav", new_id()));
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| wav_writer::WavFile::create(&tmp, 2, rate))
        .and_then(|mut f| {
            f.append_samples(samples, &mut Vec::new())?;
            f.flush_header()?;
            f.sync()
        });
    let stored = written.and_then(|()| {
        crate::project::store_sample(
            dir,
            stem,
            &tmp,
            crate::project::Place::Move,
            crate::platform::fs::Durability::Synced,
        )
    });
    stored.map(|s| s.path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

impl ClipLibraries<'_> {
    /// `clip`'s own colour and whether the user picked it; `None` for a
    /// kind drawn in its track's colour (MIDI, Automation) or a missing clip.
    pub(crate) fn own_color(&self, clip: ClipRef) -> Option<(Color32, bool)> {
        match clip {
            ClipRef::Midi(id) => own_color_of(self.midi, id),
            ClipRef::Sample(id) => own_color_of(self.sample, id),
            ClipRef::Automation(_) => None,
        }
    }

    pub(crate) fn name(&self, clip: ClipRef) -> Option<String> {
        match clip {
            ClipRef::Midi(id) => self
                .midi
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.clone()),
            ClipRef::Sample(id) => self
                .sample
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.clone()),
            ClipRef::Automation(id) => self
                .automation
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.clone()),
        }
    }

    /// Placement `instance_id` of `kind` on `track`, as `(start beat,
    /// length in beats)`.
    pub(crate) fn span(
        &self,
        track: &Track,
        kind: ClipKind,
        instance_id: u64,
    ) -> Option<(f32, f32)> {
        let copy = track.clip_instance_copy(kind, instance_id)?;
        Some((copy.start_beat(), copy.drawn_length(self)))
    }

    /// The beat where `track`'s last placement of `kind` ends; 0 on an empty lane.
    pub(crate) fn lane_end(&self, track: &Track, kind: ClipKind) -> f32 {
        track
            .clip_ids(kind)
            .into_iter()
            .filter_map(|id| self.span(track, kind, id))
            .map(|(start, len)| start + len)
            .fold(0.0, f32::max)
    }

    /// The placement of `kind` under `beat` on `track` (topmost on an
    /// overlap), as `(instance id, the library clip it places)`.
    pub(crate) fn hit(&self, track: &Track, kind: ClipKind, beat: f32) -> Option<(u64, ClipRef)> {
        match kind {
            ClipKind::Midi => {
                let id = hit_test_body(&track.midi_instances, beat, |inst: &MidiClipInstance| {
                    inst.effective_length(self.midi, self.beats_per_bar)
                })?;
                let inst = track.midi_instances.iter().find(|c| c.id == id)?;
                Some((id, ClipRef::Midi(inst.midi_id)))
            }
            ClipKind::Sample => {
                let id = hit_test_body(
                    &track.sample_instances,
                    beat,
                    |inst: &SampleClipInstance| inst.length_beats(self.sample, &self.map),
                )?;
                let inst = track.sample_instances.iter().find(|c| c.id == id)?;
                Some((id, ClipRef::Sample(inst.sample_id)))
            }
            ClipKind::Automation => {
                let id = hit_test_body(
                    &track.automation_instances,
                    beat,
                    |inst: &AutomationClipInstance| inst.effective_length(self.automation),
                )?;
                let inst = track.automation_instances.iter().find(|c| c.id == id)?;
                Some((id, ClipRef::Automation(inst.clip_id)))
            }
        }
    }
}

/// Whether a library already reads in natural name order (the one rule every Sort uses).
fn is_name_sorted<T>(library: &[T], name: impl Fn(&T) -> &str) -> bool {
    library.is_sorted_by(|a, b| crate::natural_order::natural_cmp(name(a), name(b)).is_le())
}

/// Reorders a library by name in natural order; equal names keep their creation order.
fn sort_by_name<T>(library: &mut [T], name: impl Fn(&T) -> &str) {
    library.sort_by(|a, b| crate::natural_order::natural_cmp(name(a), name(b)));
}

impl SlimphonicApp {
    pub(crate) fn clip_libraries(&self) -> ClipLibraries<'_> {
        ClipLibraries {
            midi: &self.midi_library,
            sample: &self.sample_library,
            automation: &self.automation_library,
            beats_per_bar: self.bar_beats(),
            map: self.played_map(),
            waiting: &[],
        }
    }

    /// The Tracks pane's stamping, a click or a frame of a Paint drag: `loaded` placed at each of
    /// `starts` (exact, `clip_placement::stamped_start` and the drag's slots) on the lane of
    /// `track_idx`, inside the gesture's one undo step (`edge`); the clip stays loaded. A
    /// gesture that stamps nothing takes no step, and a `Begin` that stamps nothing ends the
    /// gesture before it, so the drag's later frames never fold into its step.
    pub(crate) fn stamp_clips(
        &mut self,
        track_idx: usize,
        loaded: &LoadedClip,
        starts: &[f32],
        edge: crate::edit_history::GestureEdge,
    ) {
        use crate::edit_history::GestureEdge;
        let owner = LaneOwner::Track(track_idx);
        if starts.is_empty()
            || !self.clip_fits(loaded.clip, &owner)
            || self.clip_libraries().name(loaded.clip).is_none()
        {
            if edge == GestureEdge::Begin {
                self.undo.gesture = None;
            }
            return;
        }
        self.gesture_step(
            edge,
            |app| app.push_app_undo(),
            |app| {
                app.within_last_undo_step(|app| {
                    for &start in starts {
                        let mut copy = loaded.copy.clone();
                        copy.as_placed_mut().placement_mut().start_beat = start.max(0.0);
                        app.place_copy(&owner, new_id(), copy);
                    }
                })
            },
        );
    }

    /// "Change color" on a clip: every placement of it follows; `None`
    /// goes back to the name colour. One undo step, none if nothing
    /// changes.
    pub(crate) fn set_clip_color(&mut self, clip: ClipRef, color: Option<Color32>) {
        let current = match clip {
            ClipRef::Midi(id) => override_of(&self.midi_library, id),
            ClipRef::Sample(id) => override_of(&self.sample_library, id),
            ClipRef::Automation(_) => None,
        };
        if current.is_none_or(|current| current == color) {
            return;
        }
        self.push_app_undo();
        match clip {
            ClipRef::Midi(id) => set_color_of(&mut self.midi_library, id, color),
            ClipRef::Sample(id) => set_color_of(&mut self.sample_library, id, color),
            ClipRef::Automation(_) => {}
        }
    }

    /// The Samples tab's "Sort": the sample library by name in natural order, so the order
    /// persists and saves. One undo step, none if it is already sorted.
    pub(crate) fn sort_sample_library(&mut self) {
        if !is_name_sorted(&self.sample_library, |c| &c.name) {
            self.push_app_undo();
            sort_by_name(&mut self.sample_library, |c| &c.name);
        }
    }

    /// The Clips tab's "Sort": the MIDI and Automation libraries by name in natural order, as
    /// [`Self::sort_sample_library`], both in one undo step.
    pub(crate) fn sort_clip_libraries(&mut self) {
        if is_name_sorted(&self.midi_library, |c| &c.name)
            && is_name_sorted(&self.automation_library, |c| &c.name)
        {
            return;
        }
        self.push_app_undo();
        sort_by_name(&mut self.midi_library, |c| &c.name);
        sort_by_name(&mut self.automation_library, |c| &c.name);
    }

    /// "Change color" on a track; `None` goes back to the name colour.
    /// One undo step, none if nothing changes.
    pub(crate) fn set_track_color(&mut self, track_idx: usize, color: Option<Color32>) {
        if self
            .tracks
            .get(track_idx)
            .is_some_and(|t| t.color_override != color)
        {
            self.push_app_undo();
            self.tracks[track_idx].color_override = color;
        }
    }

    /// The focus of the selected placements, while it still exists and sits on a track (the
    /// tempo row's has no track index). The selection is independent of the clip loaded on the
    /// cursor.
    #[cfg(test)]
    pub(crate) fn selected_clip_instance(&self) -> Option<(usize, SelectedClipInstance)> {
        let sel = self.clip_selection.focus()?;
        let idx = self
            .tracks
            .iter()
            .position(|t| Some(t.id) == sel.track_id())?;
        self.placement_of(&LaneOwner::Track(idx), sel.kind, sel.instance_id)?;
        Some((idx, sel))
    }

    /// The library clip the focus of the selection places, on a track or the tempo row.
    pub(crate) fn selected_placed_clip(&self) -> Option<ClipRef> {
        let sel = self.clip_selection.focus()?;
        match self.lane_owner_of(&sel)? {
            LaneOwner::Track(idx) => self.tracks[idx].placed_clip(sel.kind, sel.instance_id),
            LaneOwner::TempoRow => self
                .tempo_row
                .instances
                .iter()
                .find(|c| c.id == sel.instance_id)
                .map(|c| ClipRef::Automation(c.clip_id)),
            LaneOwner::MidiLane { .. } => None,
        }
    }

    /// Where selection entry `sel` sits now; `None` if its track is gone.
    fn lane_owner_of(&self, sel: &SelectedClipInstance) -> Option<LaneOwner> {
        match sel.owner {
            SelectionOwner::Track(id) => self
                .tracks
                .iter()
                .position(|t| t.id == id)
                .map(LaneOwner::Track),
            SelectionOwner::TempoRow => Some(LaneOwner::TempoRow),
        }
    }

    /// The selected placements the keys and menus may edit: [`Self::existing_members`], less
    /// the tempo row's while the tempo comes from outside (`tempo_from_outside`: the row is
    /// inert to the pointer then, and to every key through here). They stay selected.
    pub(crate) fn selection_members(&self) -> Vec<SelectedMember> {
        let row_locked = self.tempo_from_outside();
        let mut members = self.existing_members();
        members.retain(|(owner, ..)| !(row_locked && *owner == LaneOwner::TempoRow));
        self.sort_samples_by_stacking(&mut members);
        members
    }

    /// Puts the sample members into their lanes' stacking order (other kinds first, in their selection order), so a
    /// move, copy or duplicate of the set keeps who covers whom.
    fn sort_samples_by_stacking(&self, members: &mut [SelectedMember]) {
        members.sort_by_cached_key(|m| match (m.1.kind, &m.0) {
            (ClipKind::Sample, LaneOwner::Track(idx)) => self.tracks[*idx]
                .sample_instances
                .iter()
                .position(|i| i.id == m.1.instance_id)
                .map(|p| (*idx, p)),
            _ => None,
        });
    }

    /// Every selected placement that still exists, tracks and tempo row alike, in selection
    /// order; stale ids are skipped.
    fn existing_members(&self) -> Vec<SelectedMember> {
        self.clip_selection
            .iter()
            .filter_map(|sel| {
                let owner = self.lane_owner_of(sel)?;
                if owner == LaneOwner::TempoRow && !self.tempo_row.shown {
                    return None;
                }
                let placement = self.placement_of(&owner, sel.kind, sel.instance_id)?;
                Some((owner, *sel, placement))
            })
            .collect()
    }

    /// The selected placements that sit on tracks, as (track index, the selection entry, its
    /// placement); the tests' view of a track-only selection.
    #[cfg(test)]
    pub(crate) fn clip_selection_resolved(&self) -> Vec<(usize, SelectedClipInstance, Placement)> {
        self.selection_members()
            .into_iter()
            .filter_map(|(owner, sel, placement)| Some((owner.track_idx()?, sel, placement)))
            .collect()
    }

    /// Forgets the selected placements that no longer exist.
    pub(crate) fn prune_clip_selection(&mut self) {
        let live: Vec<SelectedClipInstance> = self
            .existing_members()
            .into_iter()
            .map(|(_, sel, _)| sel)
            .collect();
        self.clip_selection.retain(|sel| live.contains(sel));
    }

    /// A click on placement `sel` with the selection modifiers applied.
    pub(crate) fn click_clip(&mut self, sel: SelectedClipInstance, mods: ClickMods) {
        self.sections.selected = None;
        self.prune_clip_selection();
        let mut selection = std::mem::take(&mut self.clip_selection);
        selection.click(sel, mods, |from, to| self.clip_range(from, to));
        self.clip_selection = selection;
    }

    /// A placement's `(start beat, length in beats)` on `owner`.
    fn member_span(&self, owner: &LaneOwner, kind: ClipKind, id: u64) -> Option<(f32, f32)> {
        match owner {
            LaneOwner::Track(idx) => self.clip_libraries().span(self.tracks.get(*idx)?, kind, id),
            LaneOwner::TempoRow => {
                let inst = self.tempo_row.instances.iter().find(|c| c.id == id)?;
                Some((
                    inst.start_beat,
                    inst.effective_length(&self.automation_library),
                ))
            }
            LaneOwner::MidiLane { .. } => None,
        }
    }

    /// The placements in the box spanned by `from` and `to`: every lane
    /// between theirs (inclusive, top to bottom, the tempo row above the
    /// tracks), the beats from the earlier start to the later end, any kind
    /// whose span intersects.
    fn clip_range(
        &self,
        from: SelectedClipInstance,
        to: SelectedClipInstance,
    ) -> Vec<SelectedClipInstance> {
        let span_of = |sel: SelectedClipInstance| {
            let owner = self.lane_owner_of(&sel)?;
            let (start, len) = self.member_span(&owner, sel.kind, sel.instance_id)?;
            Some((start, start + len))
        };
        // The row is lane 0, track `i` lane `i + 1`.
        let lane_of = |sel: SelectedClipInstance| {
            Some(match self.lane_owner_of(&sel)? {
                LaneOwner::Track(i) => i + 1,
                _ => 0,
            })
        };
        let (Some((a0, a1)), Some((b0, b1)), Some(la), Some(lb)) =
            (span_of(from), span_of(to), lane_of(from), lane_of(to))
        else {
            return vec![to];
        };
        let (lo, hi) = (a0.min(b0), a1.max(b1));
        let (top, bottom) = (la.min(lb), la.max(lb));
        let ids: Vec<u64> = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(i, _)| (top..=bottom).contains(&(i + 1)))
            .map(|(_, t)| t.id)
            .collect();
        let mut out = self.clips_in_beats(&ids, top == 0, lo, hi);
        // The clicked clip is always part of its own range.
        if !out.contains(&to) {
            out.push(to);
        }
        out
    }

    /// Every placement of any kind on the tempo row (`with_row`, first) and on the tracks
    /// `track_ids` (in track order) whose span intersects the beats `lo..hi`.
    pub(crate) fn clips_in_beats(
        &self,
        track_ids: &[u64],
        with_row: bool,
        lo: f32,
        hi: f32,
    ) -> Vec<SelectedClipInstance> {
        let libs = self.clip_libraries();
        let mut out = Vec::new();
        if with_row && self.tempo_row.shown {
            for inst in &self.tempo_row.instances {
                let len = inst.effective_length(&self.automation_library);
                if inst.start_beat < hi && inst.start_beat + len > lo {
                    out.push(SelectedClipInstance::on_tempo_row(inst.id));
                }
            }
        }
        for track in self
            .tracks
            .iter()
            .filter(|t| track_ids.contains(&t.id) && !t.is_frozen())
        {
            let ids = [ClipKind::Midi, ClipKind::Sample, ClipKind::Automation]
                .into_iter()
                .flat_map(|kind| track.clip_ids(kind).into_iter().map(move |id| (kind, id)));
            for (kind, instance_id) in ids {
                let Some((start, len)) = libs.span(track, kind, instance_id) else {
                    continue;
                };
                if start < hi && start + len > lo {
                    out.push(SelectedClipInstance::on_track(track.id, kind, instance_id));
                }
            }
        }
        out
    }

    /// Ctrl+A: every placement of every kind on every track and the tempo row becomes the
    /// clip selection; the track selection stays.
    pub(crate) fn select_all_clips(&mut self) {
        let ids: Vec<u64> = self.tracks.iter().map(|t| t.id).collect();
        let all = self.clips_in_beats(&ids, true, f32::NEG_INFINITY, f32::INFINITY);
        self.clip_selection.replace(all);
    }

    /// A finished box on the Tracks lanes: the placements on `track_ids` (and on the tempo row,
    /// if the box reached it) intersecting the beats `lo..hi` are added to the selection
    /// (`adds`) or become it; an empty box clears it. Never touches the track selection.
    pub(crate) fn box_select_clips(
        &mut self,
        track_ids: &[u64],
        with_row: bool,
        lo: f32,
        hi: f32,
        adds: bool,
    ) {
        self.sections.selected = None;
        self.prune_clip_selection();
        let hits = self.clips_in_beats(track_ids, with_row, lo, hi);
        if adds {
            self.clip_selection.extend(hits);
        } else {
            self.clip_selection.replace(hits);
        }
    }

    /// Delete/Backspace in the Tracks pane: removes every selected
    /// placement (never its library clip), as one undo step. False if
    /// nothing is selected.
    pub(crate) fn delete_selected_clips(&mut self) -> bool {
        if self.refuse_if_selection_frozen() {
            return false;
        }
        let members = self.selection_members();
        if members.is_empty() {
            return false;
        }
        self.as_one_undo_step(|app| {
            for (owner, sel, _) in members {
                app.remove_clip_instance(&owner, sel.kind, sel.instance_id);
            }
        });
        self.clip_selection.clear();
        true
    }

    /// A sample track's "Remove covered takes": the placements `ids` (computed at the click
    /// from the lane, `clip_mix::removable_ids`) go as one undo step; their files stay.
    pub(crate) fn remove_covered_takes(&mut self, track_idx: usize, ids: &[u64]) {
        if self.refuse_if_frozen(track_idx) {
            return;
        }
        self.as_one_undo_step(|app| {
            for &id in ids {
                app.remove_sample_instance(track_idx, id);
            }
        });
        self.prune_clip_selection();
        self.status.info(if ids.len() == 1 {
            "Removed 1 covered take".to_string()
        } else {
            format!("Removed {} covered takes", ids.len())
        });
    }

    /// Ctrl+D in the Tracks pane: the selected placements (trim and pinned
    /// length included) copied as a block right after themselves, each on
    /// its own track (or the tempo row) at `start + block length` (the block
    /// runs from the earliest start to the latest end; for one clip, that is
    /// "abutting its end"). The copies become the selection, as one undo
    /// step. False if nothing is selected.
    pub(crate) fn duplicate_selected_clip(&mut self) -> bool {
        if self.refuse_if_selection_frozen() {
            return false;
        }
        let members = self.selection_members();
        if members.is_empty() {
            return false;
        }
        let spans: Vec<Option<(f32, f32)>> = members
            .iter()
            .map(|(owner, sel, _)| self.member_span(owner, sel.kind, sel.instance_id))
            .collect();
        let earliest = spans
            .iter()
            .flatten()
            .map(|(start, _)| *start)
            .fold(f32::INFINITY, f32::min);
        let latest = spans
            .iter()
            .flatten()
            .map(|(start, len)| start + len)
            .fold(f32::NEG_INFINITY, f32::max);
        let block = latest - earliest;
        let copies = self.as_one_undo_step(|app| {
            let mut copies = Vec::new();
            for (owner, sel, _) in members {
                let Some(mut copy) = app.instance_copy(&owner, sel.kind, sel.instance_id) else {
                    continue;
                };
                let new_id = new_id();
                copy.shift_start(block);
                app.finish_duplicate_clip_instance(&owner, new_id, copy);
                copies.push(SelectedClipInstance {
                    instance_id: new_id,
                    ..sel
                });
            }
            copies
        });
        // No drop follows: this is not a drag's copy.
        self.duplicating_instance = None;
        let any = !copies.is_empty();
        self.clip_selection.replace(copies);
        any
    }

    /// Ctrl+J: the selected MIDI clips of each track (two or more) joined into one new clip
    /// each, as one undo step; the new clips become the selection. False, and nothing
    /// changed, when no track has two to join or the selection is frozen.
    pub(crate) fn join_selected_clips(&mut self) -> bool {
        if self.refuse_if_selection_frozen() {
            return false;
        }
        let mut groups: Vec<(usize, ClipKind, Vec<u64>)> = Vec::new();
        for (owner, sel, _) in self.selection_members() {
            let Some(track) = owner.track_idx() else {
                continue;
            };
            if !matches!(sel.kind, ClipKind::Midi | ClipKind::Sample) {
                continue;
            }
            match groups.iter_mut().find(|g| (g.0, g.1) == (track, sel.kind)) {
                Some(group) => group.2.push(sel.instance_id),
                None => groups.push((track, sel.kind, vec![sel.instance_id])),
            }
        }
        groups.retain(|g| g.2.len() >= 2);
        if groups.is_empty() {
            return false;
        }
        let joined = self.as_one_undo_step(|app| {
            groups
                .into_iter()
                .filter_map(|(track, kind, ids)| {
                    let id = match kind {
                        ClipKind::Sample => app.join_sample_instances(track, &ids)?,
                        _ => app.join_midi_instances(track, &ids)?,
                    };
                    Some(SelectedClipInstance::on_track(
                        app.tracks[track].id,
                        kind,
                        id,
                    ))
                })
                .collect::<Vec<_>>()
        });
        if joined.is_empty() {
            // Every group was refused: no step to keep.
            self.cancel_pending_undo();
            return false;
        }
        self.clip_selection.replace(joined);
        true
    }

    /// Replaces `ids`, sample placements on track `track_idx`, by one placement of a newly
    /// rendered file (the engine's clip mixer offline, no track effects) over their span, at
    /// the stack position of the topmost of them. The old clips stay in the library. A refusal
    /// says why on the Status bar and changes nothing. No undo step.
    fn join_sample_instances(&mut self, track_idx: usize, ids: &[u64]) -> Option<u64> {
        let audio = self.audio.as_ref()?;
        let (rate, generation) = (audio.sample_rate, audio.map_generation());
        // A read-only song refuses before the render wait and the render.
        let dir = match self.bake_dir() {
            Ok(dir) => dir,
            Err(refusal) => {
                self.status.warn(refusal);
                return None;
            }
        };
        let owner = LaneOwner::Track(track_idx);
        let map = self.played_map();
        let lo = {
            let lane = &self.tracks[track_idx].sample_instances;
            let span_of = |i: &crate::SampleClipInstance| {
                let start = i.placement.start_beat;
                (start, start + i.length_beats(&self.sample_library, &map))
            };
            let chosen = lane.iter().filter(|i| ids.contains(&i.id)).map(span_of);
            let lo = chosen.clone().fold(f32::MAX, |a, s| a.min(s.0));
            let hi = chosen.fold(f32::MIN, |a, s| a.max(s.1));
            let inside = lane
                .iter()
                .filter(|i| !ids.contains(&i.id))
                .map(span_of)
                .any(|(s, e)| s < hi && e > lo);
            if inside {
                self.status
                    .warn(crate::texts::text("tracks.join_select_all").to_string());
                return None;
            }
            lo
        };
        if let Some(note) = self.finish_pending_clip_renders() {
            self.status.warn(note);
            return None;
        }
        let lane = &self.tracks[track_idx].sample_instances;
        let top = lane.iter().rposition(|i| ids.contains(&i.id))?;
        let chosen: Vec<_> = lane
            .iter()
            .filter(|i| ids.contains(&i.id))
            .cloned()
            .collect();
        let first = chosen
            .iter()
            .min_by(|a, b| a.start_beat.total_cmp(&b.start_beat))?;
        let name = self
            .sample_library
            .iter()
            .find(|c| c.id == first.sample_id)?
            .name
            .clone();
        let samples = self.render_group(&chosen, &map, (rate, generation))?;
        let stem = format!("{name} joined");
        let file = match store_joined_file(&dir, &stem, &samples, rate) {
            Ok(file) => file,
            Err(e) => {
                self.status.warn(e);
                return None;
            }
        };
        let sample_id = match self.find_or_create_sample_clip(&file) {
            Ok(id) => id,
            Err(e) => {
                self.status.warn(e);
                return None;
            }
        };
        let placed = self.place_clip(&owner, crate::ClipRef::Sample(sample_id), lo)?;
        let lane = &mut self.tracks[track_idx].sample_instances;
        let new = lane.pop()?;
        lane.insert(top, new);
        for &id in ids {
            self.remove_clip_instance(&owner, ClipKind::Sample, id);
        }
        // The song now plays the file; a take audition would reorder the lane under it.
        let track_id = self.tracks[track_idx].id;
        if (self.tracks_view.heard_take.as_ref()).is_some_and(|h| h.track_id == track_id) {
            self.tracks_view.heard_take = None;
        }
        Some(placed)
    }

    /// `chosen` (in lane order) mixed by the engine's clip player over their span: interleaved
    /// stereo at `rate`. `None` while a clip has no full render.
    pub(crate) fn render_group(
        &self,
        chosen: &[crate::SampleClipInstance],
        map: &crate::tempo_map::TempoMap,
        (rate, generation): (u32, u64),
    ) -> Option<Vec<f32>> {
        let declick = self.declick_clip_edges;
        let schedule = self.clip_audio.schedule_for(
            chosen,
            &self.sample_library,
            map,
            (rate, generation, declick),
        )?;
        let from = schedule.clips.iter().map(|c| c.clip.start_frame).min()?;
        let to = schedule
            .clips
            .iter()
            .map(|c| c.clip.start_frame + c.clip.len_frames)
            .max()?;
        Some(crate::audio::render_clips(
            &schedule,
            map,
            rate,
            from,
            (to - from) as usize,
        ))
    }

    /// Replaces `ids`, MIDI placements on track `track_idx`, by one placement of a new plain
    /// clip (`new_plain_clip`: the notes as played, in song position) over their span, its
    /// length pinned there. The old clips stay in the library. No undo step.
    fn join_midi_instances(&mut self, track_idx: usize, ids: &[u64]) -> Option<u64> {
        let beats_per_bar = self.time_sig().bar_beats();
        let mut parts = Vec::new();
        for inst in self.tracks[track_idx]
            .midi_instances
            .iter()
            .filter(|i| ids.contains(&i.id))
        {
            let (clip, trim, length) =
                crate::instance_window(inst, &self.midi_library, beats_per_bar)?;
            let notes =
                crate::performed_expanded(clip, trim, length, clip.loop_region(), 0, self.key);
            parts.push((inst.start_beat, length, inst.midi_id, notes));
        }
        parts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (start, first_clip) = (parts.first()?.0, parts.first()?.2);
        let end = parts.iter().map(|p| p.0 + p.1).fold(start, f32::max);
        let mut played: Vec<_> = parts
            .into_iter()
            .flat_map(|(at, _, _, notes)| {
                notes.into_iter().map(move |mut n| {
                    n.offset += at - start;
                    n
                })
            })
            .collect();
        played.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        let new_clip = self.new_plain_clip(first_clip, &played, "joined")?;
        let placed = self.place_clip(
            &LaneOwner::Track(track_idx),
            crate::ClipRef::Midi(new_clip),
            start,
        )?;
        for &id in ids {
            self.remove_midi_instance(track_idx, id);
        }
        let instance = self.tracks[track_idx]
            .midi_instances
            .iter_mut()
            .find(|i| i.id == placed)?;
        instance.placement.length = crate::clip_placement::PlacementLength::Pinned(end - start);
        Some(placed)
    }

    /// A copy of the take `instance_id` of `from_track`, limited to `[lo - lead, hi]` (clamped
    /// to the take; the lead is `clip_mix::PUNCH_CROSSFADE_SECS` before `lo` at the tempo there,
    /// or what the take has) and stacked on top of `to_track`'s lane, at the same song position
    /// so its audio is the take's sample for sample. The cut edges lose the take's fades, so the
    /// inside-another-clip rule (`clip_mix` auto fades) makes both crossfades complete at `lo`
    /// and `hi`. One undo step; the copy becomes the selection, as after Ctrl+D. `None` (and
    /// nothing changed) for a frozen target, an unknown take or an empty span.
    pub(crate) fn copy_take_span(
        &mut self,
        from_track: usize,
        instance_id: u64,
        lo: f32,
        hi: f32,
        to_track: usize,
    ) -> Option<u64> {
        if self.refuse_if_frozen(to_track) {
            return None;
        }
        let owner = LaneOwner::Track(to_track);
        let whole =
            self.instance_copy(&LaneOwner::Track(from_track), ClipKind::Sample, instance_id)?;
        let libs = self.clip_libraries();
        let start = whole.start_beat();
        let end = start + whole.drawn_length(&libs);
        // A range dragged right to left comes in swapped.
        let (lo, hi) = (lo.min(hi).max(start), lo.max(hi).min(end));
        if hi <= lo {
            return None;
        }
        let from = (libs
            .map
            .beat_before(f64::from(lo), crate::clip_mix::PUNCH_CROSSFADE_SECS)
            as f32)
            .max(start);
        let mut part = whole;
        if from > start {
            part = part.split_at(from, &libs)?.1;
        }
        if hi < end {
            part = part.split_at(hi, &libs)?.0;
        }
        drop(libs);
        let id = new_id();
        let selected =
            SelectedClipInstance::on_track(self.tracks[to_track].id, ClipKind::Sample, id);
        self.as_one_undo_step(|app| app.place_copy(&owner, id, part));
        self.clip_selection.replace(vec![selected]);
        Some(id)
    }

    /// A clone of one placement on `owner`, for a duplicate or the clipboard.
    fn instance_copy(
        &self,
        owner: &LaneOwner,
        kind: ClipKind,
        id: u64,
    ) -> Option<ClipInstanceCopy> {
        match owner {
            LaneOwner::Track(idx) => self.tracks.get(*idx)?.clip_instance_copy(kind, id),
            LaneOwner::TempoRow => {
                let inst = self.tempo_row.instances.iter().find(|c| c.id == id)?;
                Some(ClipInstanceCopy::Automation(inst.clone()))
            }
            LaneOwner::MidiLane { .. } => None,
        }
    }

    /// Ctrl+C: the selected placements onto the clip clipboard, with their
    /// offsets from the block's earliest start and top-most track row.
    /// Returns how many; an empty selection leaves the clipboard alone.
    pub(crate) fn copy_selected_clips(&mut self) -> usize {
        let members = self.selection_members();
        if members.is_empty() {
            return 0;
        }
        let earliest = members
            .iter()
            .map(|(_, _, p)| p.start_beat)
            .fold(f32::INFINITY, f32::min);
        // The tempo row has no row offset: its clips always paste back onto it.
        let top = members.iter().filter_map(|m| m.0.track_idx()).min();
        let top_track_id = top.map(|t| self.tracks[t].id);
        let clips: Vec<ClipboardClip> = members
            .iter()
            .filter_map(|(owner, sel, placement)| {
                Some(ClipboardClip {
                    kind: sel.kind,
                    copy: self.instance_copy(owner, sel.kind, sel.instance_id)?,
                    offset_beats: placement.start_beat - earliest,
                    row_offset: owner.track_idx().zip(top).map_or(0, |(idx, top)| idx - top),
                    top_track_id,
                })
            })
            .collect();
        let count = clips.len();
        if count > 0 {
            self.clip_clipboard = clips;
        }
        count
    }

    /// Ctrl+X: copy, then remove the originals (one undo step). Returns
    /// how many were cut.
    pub(crate) fn cut_selected_clips(&mut self) -> usize {
        if self.refuse_if_selection_frozen() {
            return 0;
        }
        let count = self.copy_selected_clips();
        if count > 0 {
            self.delete_selected_clips();
        }
        count
    }

    /// Ctrl+V: the clipboard's block pasted with its earliest start at the
    /// playhead. A tempo or adjustment clip goes to the tempo row, a knob
    /// clip to the track at the block's top row (the focus track, else the
    /// block's source row, else the first row) plus its row offset
    /// (`automation::clip_fits` decides). A clip whose row is missing or
    /// cannot hold its kind is skipped. The copies become the selection; one
    /// undo step. Returns (pasted, skipped).
    pub(crate) fn paste_clips_at_playhead(&mut self) -> (usize, usize) {
        if self.clip_clipboard.is_empty() {
            return (0, 0);
        }
        let clips = self.clip_clipboard.clone();
        let top_row = self
            .focus_track_idx()
            .or_else(|| {
                let id = clips.iter().find_map(|c| c.top_track_id)?;
                self.tracks.iter().position(|t| t.id == id)
            })
            .unwrap_or(0);
        let playhead = self.playhead_beats.max(0.0);
        let targets: Vec<Option<LaneOwner>> = clips
            .iter()
            .map(|c| {
                if let ClipRef::Automation(id) = c.copy.clip_ref() {
                    let fits_row = self
                        .automation_library
                        .iter()
                        .find(|l| l.id == id)
                        .is_some_and(|l| l.fits(&LaneOwner::TempoRow));
                    if self.tempo_row.shown && !self.tempo_from_outside() && fits_row {
                        return Some(LaneOwner::TempoRow);
                    }
                }
                let row = top_row + c.row_offset;
                let track = self.tracks.get(row)?;
                let accepts_midi =
                    crate::track_hierarchy::accepts_midi_clips(&self.tracks, track.id);
                let kind_fits = match c.copy.clip_ref() {
                    ClipRef::Automation(id) => self
                        .automation_library
                        .iter()
                        .find(|l| l.id == id)
                        .is_none_or(|l| l.fits(&LaneOwner::Track(row))),
                    _ => true,
                };
                (kind_fits
                    && crate::ui::tracks::track_holds_clip_kind(track.kind, accepts_midi, c.kind))
                .then_some(LaneOwner::Track(row))
            })
            .collect();
        if targets
            .iter()
            .flatten()
            .filter_map(LaneOwner::track_idx)
            .any(|row| self.refuse_if_frozen(row))
        {
            return (0, 0);
        }
        let skipped = targets.iter().filter(|t| t.is_none()).count();
        if skipped == clips.len() {
            return (0, skipped);
        }
        let pasted = self.as_one_undo_step(|app| {
            let mut pasted = Vec::new();
            for (clip, target) in clips.into_iter().zip(targets) {
                let Some(owner) = target else { continue };
                let mut copy = clip.copy;
                // The copy still sits at its source start: put the block's
                // earliest start on the playhead.
                let new_id = new_id();
                let from = copy.start_beat();
                let at = playhead + clip.offset_beats;
                copy.shift_start(at - from);
                let library = copy.clip_ref();
                app.finish_duplicate_clip_instance(&owner, new_id, copy);
                let sel = match owner {
                    LaneOwner::Track(row) => {
                        SelectedClipInstance::on_track(app.tracks[row].id, clip.kind, new_id)
                    }
                    _ => SelectedClipInstance::on_tempo_row(new_id),
                };
                pasted.push((library, owner, sel));
            }
            pasted
        });
        self.duplicating_instance = None;
        let count = pasted.len();
        // The cursor carries the first pasted track clip so a click on empty lane stamps it (a
        // tempo clip would be refused there).
        if let Some((library, _, _)) = pasted
            .iter()
            .find(|(_, owner, _)| owner.track_idx().is_some())
        {
            self.loaded_clip = Some(LoadedClip::new(*library));
        }
        self.clip_selection
            .replace(pasted.into_iter().map(|(_, _, s)| s).collect());
        (count, skipped)
    }

    /// The set a drag of one placement on `source` moves: `Some` when it is one of two or more
    /// selected placements that still exist.
    pub(crate) fn dragged_clip_set(
        &self,
        kind: ClipKind,
        source: &LaneOwner,
        instance_id: u64,
        grab_offset_beats: f32,
    ) -> Option<SetDragPlan> {
        let owner = match source {
            LaneOwner::Track(idx) => SelectionOwner::Track(self.tracks.get(*idx)?.id),
            LaneOwner::TempoRow => SelectionOwner::TempoRow,
            LaneOwner::MidiLane { .. } => return None,
        };
        let dragged = SelectedClipInstance {
            owner,
            kind,
            instance_id,
        };
        let members = self.selection_members();
        if members.len() < 2 {
            return None;
        }
        let dragged_start = members.iter().find(|m| m.1 == dragged)?.2.start_beat;
        let owner = self.lane_owner_of(&dragged)?;
        let (_, dragged_len) = self.member_span(&owner, dragged.kind, dragged.instance_id)?;
        Some(SetDragPlan {
            members,
            dragged_start,
            dragged_len,
            grab_offset_beats,
        })
    }

    /// Moves every member of `plan` by `delta` beats on its own track, as
    /// one undo step. Refused when any member sits on a frozen track.
    pub(crate) fn move_clip_set(&mut self, plan: &SetDragPlan, delta: f32) {
        if self.set_touches_frozen_track(plan) {
            return;
        }
        self.as_one_undo_step(|app| app.shift_set(plan, delta));
    }

    /// Whether a member of `plan` sits on a frozen track (the Status bar says so).
    pub(crate) fn set_touches_frozen_track(&mut self, plan: &SetDragPlan) -> bool {
        plan.members
            .iter()
            .filter_map(|(owner, _, _)| owner.track_idx())
            .any(|idx| self.refuse_if_frozen(idx))
    }

    /// Puts every member of `plan` at its planned start plus `delta` (never before beat 0).
    pub(crate) fn shift_set(&mut self, plan: &SetDragPlan, delta: f32) {
        for (owner, sel, placement) in &plan.members {
            self.with_placement_mut(owner, sel.kind, sel.instance_id, |p| {
                p.start_beat = (placement.start_beat + delta).max(0.0)
            });
            if let (ClipKind::Sample, LaneOwner::Track(idx)) = (sel.kind, owner) {
                crate::app_samples::raise_to_top(
                    &mut self.tracks[*idx].sample_instances,
                    sel.instance_id,
                );
            }
        }
    }

    /// A copy-modifier press on one of several selected placements: every
    /// selected placement is copied in place, in lane order (so the copies stack as the
    /// originals do), the copies become the selection, the pressed one's copy last, and
    /// the drag that follows moves them. One undo step, which the drop
    /// joins. Returns the pressed placement's copy id.
    pub(crate) fn duplicate_selection_for_drag(
        &mut self,
        pressed: SelectedClipInstance,
    ) -> Option<u64> {
        let members: Vec<(LaneOwner, SelectedClipInstance)> = self
            .selection_members()
            .into_iter()
            .map(|(owner, sel, _)| (owner, sel))
            .collect();
        if !members.iter().any(|m| m.1 == pressed) {
            return None;
        }
        // Refused at the press, as `move_clip_set` refuses the move: the drop would be refused
        // and leave the copies behind.
        let touches_frozen = members
            .iter()
            .filter_map(|(owner, _)| owner.track_idx())
            .any(|idx| self.refuse_if_frozen(idx));
        if touches_frozen {
            return None;
        }
        let selection_before = self.clip_selection.clone();
        let mark = self.undo_mark();
        let (mut copies, at) = self.as_one_undo_step(|app| {
            let (mut copies, mut at) = (Vec::new(), None);
            for (owner, sel) in members {
                let Some(copy) = app.instance_copy(&owner, sel.kind, sel.instance_id) else {
                    continue;
                };
                let new_id = new_id();
                app.finish_duplicate_clip_instance(&owner, new_id, copy);
                if sel == pressed {
                    at = Some(copies.len());
                }
                copies.push(SelectedClipInstance {
                    instance_id: new_id,
                    ..sel
                });
            }
            (copies, at)
        });
        // The pressed copy last: it is the focus.
        let pressed_copy = copies.remove(at?);
        copies.push(pressed_copy);
        self.duplicating_instance = Some(DragCopy {
            copy: (pressed_copy.kind, pressed_copy.instance_id),
            selection_before,
            mark,
        });
        self.clip_selection.replace(copies);
        Some(pressed_copy.instance_id)
    }

    /// A placement's `Placement`, by kind.
    fn placement_of(&self, owner: &LaneOwner, kind: ClipKind, id: u64) -> Option<Placement> {
        let track = match owner {
            LaneOwner::Track(idx) => self.tracks.get(*idx)?,
            LaneOwner::TempoRow => {
                let inst = self.tempo_row.instances.iter().find(|c| c.id == id)?;
                return (kind == ClipKind::Automation).then_some(inst.placement);
            }
            LaneOwner::MidiLane { .. } => return None,
        };
        Some(match kind {
            ClipKind::Midi => track.midi_instances.iter().find(|c| c.id == id)?.placement,
            ClipKind::Sample => {
                track
                    .sample_instances
                    .iter()
                    .find(|c| c.id == id)?
                    .placement
            }
            ClipKind::Automation => {
                track
                    .automation_instances
                    .iter()
                    .find(|c| c.id == id)?
                    .placement
            }
        })
    }

    /// A frame of an edge trim. The press frame opens one undo step and plans who trims; each
    /// later frame moves the same edge of every planned clip by the trimmed clip's snapped
    /// travel, each clamped by its own limits.
    pub(crate) fn trim_clips(&mut self, trim: ClipTrim) {
        let Some(pointer) = trim.pointer else {
            self.push_app_undo();
            self.tracks_view.clip_trim = Some(self.plan_clip_trim(&trim));
            return;
        };
        let Some(plan) = self.tracks_view.clip_trim.take() else {
            return;
        };
        let sample_map = self.played_map();
        let trimmed = |(owner, kind, state): &(LaneOwner, ClipKind, InstanceDragState)| {
            *owner == trim.owner
                && *kind == trim.kind
                && state.instance_id == trim.state.instance_id
        };
        if plan.members.iter().any(trimmed) {
            let map = (trim.kind == ClipKind::Sample).then_some(&sample_map);
            let travel =
                trim.state
                    .snapped_travel(pointer.delta_beats, pointer.grid, pointer.snap, map);
            for (owner, kind, state) in &plan.members {
                let mut state = state.following(pointer.grid, pointer.snap);
                if *kind == ClipKind::Sample {
                    state.max_length = self.sample_audio_end_length(owner, state.instance_id);
                }
                self.with_placement_mut(owner, *kind, state.instance_id, |p| {
                    // The travel is already snapped.
                    if *kind == ClipKind::Sample {
                        resize_placement_on_map(p, &state, travel, pointer.grid, false, &sample_map)
                    } else {
                        resize_placement(p, &state, travel, pointer.grid, false)
                    }
                });
            }
        }
        self.tracks_view.clip_trim = Some(plan);
    }

    /// How far a sample clip's right edge may reach (`f32::MAX` for none). A clip already longer
    /// than its audio (a tempo change after the fact) stays so until its edge is dragged.
    fn sample_audio_end_length(&self, owner: &LaneOwner, id: u64) -> f32 {
        let LaneOwner::Track(idx) = owner else {
            return f32::MAX;
        };
        let libs = self.clip_libraries();
        (self.tracks.get(*idx))
            .and_then(|t| t.sample_instances.iter().find(|c| c.id == id))
            .and_then(|c| c.audio_end_length(libs.sample, &libs.map))
            .unwrap_or(f32::MAX)
    }

    /// The trimmed clip, plus the rest of the selection when it is one of it (a clip on a frozen
    /// track stays as it is).
    fn plan_clip_trim(&self, trim: &ClipTrim) -> ClipTrimPlan {
        let selected = self.selection_members();
        let is_trimmed = |owner: &LaneOwner, sel: &SelectedClipInstance| {
            *owner == trim.owner
                && sel.kind == trim.kind
                && sel.instance_id == trim.state.instance_id
        };
        let mut members = vec![(trim.owner, trim.kind, trim.state)];
        if selected
            .iter()
            .any(|(owner, sel, _)| is_trimmed(owner, sel))
        {
            for (owner, sel, placement) in &selected {
                let frozen = owner
                    .track_idx()
                    .is_some_and(|i| self.tracks[i].is_frozen());
                if is_trimmed(owner, sel) || frozen {
                    continue;
                }
                let Some((_, length)) = self.member_span(owner, sel.kind, sel.instance_id) else {
                    continue;
                };
                members.push((
                    *owner,
                    sel.kind,
                    InstanceDragState::of_placement(
                        sel.instance_id,
                        placement,
                        trim.state.kind,
                        length,
                    ),
                ));
            }
        }
        ClipTrimPlan { members }
    }

    /// One frame of a take join drag (the undo step is opened by the press): the in-use
    /// `pick`'s edge moves so the join lands on `beat` (a left join is the pick's start plus its
    /// crossfade lead), a trim inside the take under it. The topmost pick of another take whose
    /// facing edge meets this one moves by the same amount; the one delta is cut back to what
    /// both can take inside their own takes.
    pub(crate) fn move_take_join(&mut self, idx: usize, pick_id: u64, right: bool, beat: f32) {
        use crate::clip_placement::{resize_left_result, resize_right_result, InstanceDragKind};
        type Clip<'a> = (&'a SampleClipInstance, f32, f32);
        const EPS: f32 = 1e-3;
        let Some(track) = self.tracks.get(idx).filter(|t| !t.is_frozen()) else {
            return;
        };
        let libs = self.clip_libraries();
        let grid = self.snap_grid();
        let clips: Vec<Clip> = (track.sample_instances.iter())
            .filter_map(|c| {
                libs.span(track, ClipKind::Sample, c.id)
                    .map(|(s, l)| (c, s, s + l))
            })
            .collect();
        // The take a pick was copied from: a lower clip of its recording covering it whole.
        let take_of = |i: usize| {
            let (c, s, e) = clips[i];
            (clips[..i].iter())
                .find(|(o, os, oe)| o.sample_id == c.sample_id && *os <= s + EPS && *oe >= e - EPS)
                .map(|&(_, ts, te)| (ts, te))
        };
        let Some(pi) = clips.iter().position(|(c, ..)| c.id == pick_id) else {
            return;
        };
        let Some(pick_take) = take_of(pi) else {
            return;
        };
        let pick = clips[pi];
        let edge = if right { pick.2 } else { pick.1 };
        let punch = crate::clip_mix::PUNCH_CROSSFADE_SECS;
        let lead = (f64::from(edge) - libs.map.beat_before(f64::from(edge), punch)) as f32;
        let meets = |&(c, s, e): &Clip| {
            c.sample_id != pick.0.sample_id
                && if right {
                    (edge - lead - EPS..=edge + EPS).contains(&s)
                } else {
                    (edge - EPS..=edge + lead + EPS).contains(&e)
                }
        };
        // A pick only: a full take whose edge happens to lie there is not the abutting copy.
        let neighbour = (0..clips.len())
            .rev()
            .filter(|&i| meets(&clips[i]))
            .find_map(|i| Some((clips[i], take_of(i)?)));
        let edge_kind = |r: bool| match r {
            true => InstanceDragKind::ResizeRight,
            false => InstanceDragKind::ResizeLeft,
        };
        let members: Vec<_> = std::iter::once((pick, pick_take, edge_kind(right)))
            .chain(neighbour.map(|(n, take)| (n, take, edge_kind(!right))))
            .map(|((c, s, e), take, kind)| {
                let state = InstanceDragState::of_placement(c.id, &c.placement, kind, e - s);
                (state.following(grid, false), take)
            })
            .collect();
        // One delta: each limit holds 0, so a later cut only shrinks it.
        let mut d = beat - if right { edge } else { edge + lead };
        for (s, (ts, te)) in &members {
            let at = s.orig_start_beat;
            d = match s.kind {
                InstanceDragKind::ResizeLeft => {
                    (resize_left_result(s, d, grid, false).0 - at).max(ts - at)
                }
                InstanceDragKind::ResizeRight => {
                    resize_right_result(s, d, grid, false, te - at) - s.orig_length
                }
            };
        }
        let map = libs.map.clone();
        drop(libs);
        let owner = LaneOwner::Track(idx);
        for (state, _) in members {
            self.with_placement_mut(&owner, ClipKind::Sample, state.instance_id, |p| {
                resize_placement_on_map(p, &state, d, grid, false, &map)
            });
        }
    }

    pub(crate) fn with_placement_mut(
        &mut self,
        owner: &LaneOwner,
        kind: ClipKind,
        id: u64,
        f: impl FnOnce(&mut Placement),
    ) {
        let placement = match owner {
            LaneOwner::TempoRow => self
                .tempo_row
                .instances
                .iter_mut()
                .find(|c| c.id == id)
                .filter(|_| kind == ClipKind::Automation)
                .map(|c| &mut c.placement),
            LaneOwner::Track(idx) => {
                let Some(track) = self.tracks.get_mut(*idx) else {
                    return;
                };
                match kind {
                    ClipKind::Midi => track
                        .midi_instances
                        .iter_mut()
                        .find(|c| c.id == id)
                        .map(|c| &mut c.placement),
                    ClipKind::Sample => track
                        .sample_instances
                        .iter_mut()
                        .find(|c| c.id == id)
                        .map(|c| &mut c.placement),
                    ClipKind::Automation => track
                        .automation_instances
                        .iter_mut()
                        .find(|c| c.id == id)
                        .map(|c| &mut c.placement),
                }
            }
            LaneOwner::MidiLane { .. } => None,
        };
        if let Some(p) = placement {
            f(p);
        }
    }

    /// Whether `clip` is in its library. A placement of one that is not (a waiting stub) takes
    /// part in no operation that needs the clip itself (open, rename, cut): those ask here and
    /// get "This clip is not there yet" on the Status bar.
    pub(crate) fn clip_is_there(&mut self, clip: ClipRef) -> bool {
        let there = self.clip_libraries().name(clip).is_some();
        if !there {
            self.status.warn(NOT_THERE_YET.to_string());
        }
        there
    }

    /// Cuts each target clip at its beats (`span_edit::cut_parts`, each cut by
    /// `ClipInstanceCopy::split_at`); the first part stays the clip's place in its lane, the
    /// others are added after it. With `drop_shorter` a clip cut once loses its shorter part
    /// (equal: the right). A cut clip that was selected leaves all its parts selected, the
    /// selection is otherwise as it was. Tempo-row clips are never cut (they have no track).
    /// One undo step; false, and none, when nothing was cut.
    pub(crate) fn cut_clips(
        &mut self,
        targets: &[(SelectedClipInstance, Vec<f32>)],
        drop_shorter: bool,
    ) -> bool {
        let libs = self.clip_libraries();
        // A stub (its clip is not there) is never cut: `clip_is_there`.
        let there = |sel: &SelectedClipInstance| {
            let track = sel
                .track_id()
                .and_then(|id| self.tracks.iter().find(|t| t.id == id));
            let clip = track.and_then(|t| t.placed_clip(sel.kind, sel.instance_id));
            clip.is_none_or(|c| libs.name(c).is_some())
        };
        let skipped = targets.iter().any(|(sel, _)| !there(sel));
        let plan: Vec<_> = targets
            .iter()
            .filter(|(sel, _)| there(sel))
            .filter_map(|(sel, beats)| {
                let idx = self.lane_owner_of(sel)?.track_idx()?;
                let copy = self.tracks[idx].clip_instance_copy(sel.kind, sel.instance_id)?;
                let parts = crate::span_edit::cut_parts(
                    &copy,
                    beats,
                    |c, beat| c.split_at(beat, &libs),
                    |c| c.drawn_length(&libs),
                    drop_shorter,
                )?;
                Some((idx, *sel, parts))
            })
            .collect();
        drop(libs);
        if skipped {
            self.status.warn(NOT_THERE_YET.to_string());
        }
        if plan.is_empty() || plan.iter().any(|(idx, ..)| self.refuse_if_frozen(*idx)) {
            return false;
        }
        self.as_one_undo_step(|app| {
            for (idx, sel, parts) in plan {
                let ids: Vec<u64> = parts.iter().map(ClipInstanceCopy::id).collect();
                app.tracks[idx].splice_instance_copies(sel.instance_id, parts);
                if app.clip_selection.contains(&sel) {
                    // A survivor with a new id leaves the old entry behind: it goes.
                    if !ids.contains(&sel.instance_id) {
                        app.clip_selection.retain(|s| *s != sel);
                    }
                    app.clip_selection.extend(
                        ids.into_iter()
                            .map(|instance_id| SelectedClipInstance { instance_id, ..sel }),
                    );
                }
            }
        });
        true
    }

    /// Ctrl+E: every selected placement the playhead is inside, cut there (`cut_clips`).
    pub(crate) fn split_selected_clips_at_playhead(&mut self) -> bool {
        let at = self.playhead_beats;
        let targets: Vec<_> = self
            .selection_members()
            .into_iter()
            .map(|(_, sel, _)| (sel, vec![at]))
            .collect();
        self.cut_clips(&targets, false)
    }

    /// Alt+Q / Ctrl+U: every selected placement's start moved onto the snap
    /// grid (nearest line, never before beat 0); one undo step. False when
    /// nothing is selected or all are on the grid already.
    pub(crate) fn quantize_selected_clips_start(&mut self) -> bool {
        if self.refuse_if_selection_frozen() {
            return false;
        }
        let grid = self.snap_grid();
        let moves: Vec<(LaneOwner, SelectedClipInstance, f32)> = self
            .selection_members()
            .into_iter()
            .filter_map(|(owner, sel, placement)| {
                let snapped = crate::span_edit::snap(placement.start_beat, grid, true).max(0.0);
                ((snapped - placement.start_beat).abs() >= 1e-6).then_some((owner, sel, snapped))
            })
            .collect();
        if moves.is_empty() {
            return false;
        }
        self.as_one_undo_step(|app| {
            for (owner, sel, snapped) in moves {
                app.with_placement_mut(&owner, sel.kind, sel.instance_id, |p| {
                    p.start_beat = snapped
                });
            }
        });
        true
    }

    /// Left/Right: every selected placement moved by `delta` beats, no
    /// snap; all-or-nothing, so none passes beat 0; one undo step. False
    /// when nothing is selected or the move does not fit.
    pub(crate) fn nudge_selected_clips(&mut self, delta: f32) -> bool {
        if self.refuse_if_selection_frozen() {
            return false;
        }
        let members = self.selection_members();
        if members.is_empty() || members.iter().any(|(_, _, p)| p.start_beat + delta < -1e-4) {
            return false;
        }
        self.as_one_undo_step(|app| {
            for (owner, sel, _) in members {
                app.with_placement_mut(&owner, sel.kind, sel.instance_id, |p| {
                    p.start_beat = (p.start_beat + delta).max(0.0)
                });
            }
        });
        true
    }

    pub(crate) fn remove_clip_instance(&mut self, owner: &LaneOwner, kind: ClipKind, id: u64) {
        match kind {
            ClipKind::Midi | ClipKind::Sample => {
                // MIDI and Sample instances always sit on a track.
                if let Some(track_idx) = owner.track_idx() {
                    if kind == ClipKind::Midi {
                        self.remove_midi_instance(track_idx, id)
                    } else {
                        self.remove_sample_instance(track_idx, id)
                    }
                }
            }
            ClipKind::Automation => self.remove_automation_instance(owner, id),
        }
    }

    /// A Ctrl+drag's copy, made at the press; the drag then moves it.
    pub(crate) fn finish_duplicate_clip_instance(
        &mut self,
        owner: &LaneOwner,
        new_id: u64,
        copy: ClipInstanceCopy,
    ) {
        let kind = match copy {
            ClipInstanceCopy::Midi(_) => ClipKind::Midi,
            ClipInstanceCopy::Sample(_) => ClipKind::Sample,
            ClipInstanceCopy::Automation(_) => ClipKind::Automation,
        };
        // Its drop, later in this gesture, joins this undo step.
        self.duplicating_instance = Some(DragCopy {
            copy: (kind, new_id),
            selection_before: self.clip_selection.clone(),
            mark: self.undo_mark(),
        });
        self.push_app_undo();
        self.place_copy(owner, new_id, copy);
    }

    /// The one placing function for a new placement: `clip` untrimmed at `start_beat` on
    /// `owner`'s lane, if it fits there (`clip_fits` says why not in the Status bar). Takes
    /// no undo step: the caller's gesture owns it. Returns the new instance's id.
    pub(crate) fn place_clip(
        &mut self,
        owner: &LaneOwner,
        clip: ClipRef,
        start_beat: f32,
    ) -> Option<u64> {
        if !self.clip_fits(clip, owner) {
            return None;
        }
        let id = new_id();
        self.place_copy(owner, id, ClipInstanceCopy::fresh(clip, start_beat))
            .then_some(id)
    }

    /// Puts `copy` on `owner`'s lane under `id`, on top of the lane's others; no fit check and
    /// no undo step (a stamp repeats an exact placement, a duplicate is a clone).
    pub(crate) fn place_copy(
        &mut self,
        owner: &LaneOwner,
        id: u64,
        mut copy: ClipInstanceCopy,
    ) -> bool {
        copy.as_placed_mut().set_id(id);
        match copy {
            ClipInstanceCopy::Midi(c) => self.midi_instances_mut(owner).map(|l| l.push(c)),
            ClipInstanceCopy::Sample(c) => self.sample_instances_mut(owner).map(|l| l.push(c)),
            ClipInstanceCopy::Automation(c) => self.instances_mut(owner).map(|l| l.push(c)),
        }
        .is_some()
    }

    /// A release nothing claimed (`SlimphonicApp::update`'s catch-all): the drag ends, and a
    /// Ctrl+drag's copy, which no drop took, is taken back.
    pub(crate) fn end_unclaimed_drag(&mut self) {
        self.dragging = None;
        self.cancel_unlanded_duplicate();
    }

    /// A Ctrl+drag's copy let go where nothing takes it: its press's undo step is retracted,
    /// every copy of a set with it, and the selection the press replaced comes back.
    fn cancel_unlanded_duplicate(&mut self) {
        let Some(drag) = self.duplicating_instance.take() else {
            return;
        };
        self.retract_to(drag.mark);
        self.clip_selection = drag.selection_before;
    }

    /// Repositions a placed clip (snapped unless `snap` is false, by either edge,
    /// `snapped_move`), moving it to another owner of the same kind if dropped there
    /// (`LaneOwner::drag_may_cross_to`). `list` picks the kind's own instance list
    /// of an owner, `kind` names it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn move_placed_clip<T: PlacedClip>(
        &mut self,
        list: for<'a> fn(&'a mut Self, &LaneOwner) -> Option<&'a mut Vec<T>>,
        kind: ClipKind,
        source: &LaneOwner,
        instance_id: u64,
        target: &LaneOwner,
        new_start_beat: f32,
        snap: bool,
    ) {
        if !source.drag_may_cross_to(target) || source.crosses_strip(target, &self.tracks) {
            return;
        }
        self.push_app_undo();
        let len = match source {
            LaneOwner::Track(idx) => self
                .tracks
                .get(*idx)
                .and_then(|track| self.clip_libraries().span(track, kind, instance_id))
                .map(|(_, len)| len),
            LaneOwner::MidiLane { .. } | LaneOwner::TempoRow => self
                .automation_instances_of(source)
                .and_then(|l| l.iter().find(|c| c.id == instance_id))
                .map(|inst| inst.effective_length(&self.automation_library)),
        }
        .unwrap_or(0.0);
        let new_start_beat =
            crate::clip_placement::snapped_move(new_start_beat, len, self.snap_grid(), snap);
        if source == target {
            if let Some(inst) =
                list(self, source).and_then(|l| l.iter_mut().find(|c| c.id() == instance_id))
            {
                inst.placement_mut().start_beat = new_start_beat;
            }
            return;
        }
        let Some(pos) =
            list(self, source).and_then(|l| l.iter().position(|c| c.id() == instance_id))
        else {
            return;
        };
        let Some(mut inst) = list(self, source).map(|l| l.remove(pos)) else {
            return;
        };
        inst.placement_mut().start_beat = new_start_beat;
        if let Some(l) = list(self, target) {
            l.push(inst);
        } else if let Some(l) = list(self, source) {
            // Target vanished somehow (shouldn't happen) — put it back
            // rather than silently discarding it.
            l.push(inst);
        }
    }

    /// Removes one placement; the library entry and other placements are
    /// untouched.
    pub(crate) fn remove_placed_clip<T: PlacedClip>(
        &mut self,
        list: for<'a> fn(&'a mut Self, &LaneOwner) -> Option<&'a mut Vec<T>>,
        owner: &LaneOwner,
        instance_id: u64,
    ) {
        self.push_app_undo();
        if let Some(l) = list(self, owner) {
            l.retain(|inst| inst.id() != instance_id);
        }
    }

    /// A track's MIDI instances (`owner` is always a track for MIDI).
    pub(crate) fn midi_instances_mut<'a>(
        &'a mut self,
        owner: &LaneOwner,
    ) -> Option<&'a mut Vec<crate::MidiClipInstance>> {
        let idx = owner.track_idx()?;
        self.tracks.get_mut(idx).map(|t| &mut t.midi_instances)
    }

    /// A track's sample instances (`owner` is always a track for Sample).
    pub(crate) fn sample_instances_mut<'a>(
        &'a mut self,
        owner: &LaneOwner,
    ) -> Option<&'a mut Vec<crate::SampleClipInstance>> {
        let idx = owner.track_idx()?;
        self.tracks.get_mut(idx).map(|t| &mut t.sample_instances)
    }
}

/// The test suites' short forms of `place_clip`.
#[cfg(test)]
impl SlimphonicApp {
    pub(crate) fn create_automation_instance(&mut self, track: usize, clip: u64, start: f32) {
        self.place_clip(&LaneOwner::Track(track), ClipRef::Automation(clip), start);
    }

    pub(crate) fn place_automation_instance(
        &mut self,
        owner: &LaneOwner,
        clip: u64,
        start: f32,
    ) -> bool {
        self.place_clip(owner, ClipRef::Automation(clip), start)
            .is_some()
    }

    pub(crate) fn place_sample_instance(&mut self, track: usize, sample: u64, start: f32) {
        self.place_clip(&LaneOwner::Track(track), ClipRef::Sample(sample), start);
    }
}

#[cfg(test)]
pub(crate) mod cut_tests;

#[cfg(test)]
mod placement_tests;

#[cfg(test)]
mod join_sample_tests;

#[cfg(test)]
mod join_tests;

#[cfg(test)]
mod clip_kind_dispatch_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use crate::InstrumentKind;

    #[test]
    fn a_pasted_sample_clip_lands_on_top_of_the_stack() {
        let mut app = SlimphonicApp::for_test();
        let track = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("paste_stack", 44100, 4410);
        app.create_sample_instance(track, &path, 0.0);
        app.create_sample_instance(track, &path, 8.0);
        let first = app.tracks[track].sample_instances[0].id;
        app.clip_selection
            .replace(vec![SelectedClipInstance::on_track(
                app.tracks[track].id,
                ClipKind::Sample,
                first,
            )]);
        assert_eq!(app.copy_selected_clips(), 1);
        app.playhead_beats = 0.0;
        assert_eq!(app.paste_clips_at_playhead(), (1, 0));
        let list = &app.tracks[track].sample_instances;
        assert_eq!(list.len(), 3);
        assert_eq!(list[2].start_beat, 0.0, "the copy, last");
        assert_ne!(list[2].id, first);
        std::fs::remove_file(&path).ok();
    }

    /// Each lane kind resolves a click to its own instance list and
    /// library clip, and nothing on an empty stretch of lane.
    #[test]
    fn hit_resolves_each_kind_to_its_own_library_clip() {
        let mut app = SlimphonicApp::for_test();
        let midi_track = app.add_track_with_name("Keys".into());
        let midi_id = app.create_kept_midi_clip(Some(midi_track));
        app.create_midi_instance(midi_track, midi_id, 0.0);

        let sample_track = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("clip_kind_hit", 44100, 44100);
        let sample_id = app
            .create_sample_instance(sample_track, &path, 0.0)
            .unwrap();

        let auto_track = app.add_automation_track();
        let auto_id = app.create_automation_clip(4.0);
        app.create_automation_instance(auto_track, auto_id, 0.0);

        let libs = app.clip_libraries();
        let cases = [
            (midi_track, ClipKind::Midi, ClipRef::Midi(midi_id)),
            (sample_track, ClipKind::Sample, ClipRef::Sample(sample_id)),
            (
                auto_track,
                ClipKind::Automation,
                ClipRef::Automation(auto_id),
            ),
        ];
        for (idx, kind, expected) in cases {
            let track = &app.tracks[idx];
            assert_eq!(track.lane_clip_kind(), kind);
            assert_eq!(
                libs.hit(track, kind, 0.5).map(|(_, clip)| clip),
                Some(expected)
            );
            assert_eq!(
                libs.hit(track, kind, 100.0),
                None,
                "{kind:?}: empty lane space"
            );
            assert!(libs.name(expected).is_some_and(|n| !n.is_empty()));
        }
        let _ = std::fs::remove_file(path);
    }

    /// The Tracks pane snaps in song beats with the project's meter: in
    /// 7/8 on a quarter grid a placed or moved clip catches the 3.5-beat
    /// bar lines, and in 4/4 it is the plain grid.
    #[test]
    fn placing_and_moving_a_clip_snaps_to_seven_eight_bars() {
        let mut app = SlimphonicApp::for_test();
        app.time_sig_num = 7;
        app.time_sig_den = 8;
        app.grid_division = 1;
        let track = app.add_track_with_name("Keys".into());
        let midi_id = app.create_midi_clip(Some(track));
        let start = crate::clip_placement::snapped_place(3.6, app.snap_grid(), true);
        app.stamp_clips(
            track,
            &LoadedClip::new(ClipRef::Midi(midi_id)),
            &[start],
            crate::edit_history::GestureEdge::Instant,
        );
        let inst = &app.tracks[track].midi_instances[0];
        assert_eq!(inst.start_beat, 3.5);
        let inst_id = inst.id;
        app.move_midi_instance(track, inst_id, track, 10.6, true);
        assert_eq!(app.tracks[track].midi_instances[0].start_beat, 10.5);
        app.move_midi_instance(track, inst_id, track, 9.2, true);
        assert_eq!(app.tracks[track].midi_instances[0].start_beat, 9.0);
        // 4/4: the bar candidate never applies, the old grid result stands.
        app.time_sig_num = 4;
        app.time_sig_den = 4;
        app.move_midi_instance(track, inst_id, track, 3.4, true);
        assert_eq!(app.tracks[track].midi_instances[0].start_beat, 3.0);
    }

    /// A moved clip off the grid's length lands with its end on the grid when the end is
    /// nearer a line than the start (`snapped_move`).
    #[test]
    fn a_moved_clip_ends_on_the_grid_when_its_end_is_nearer() {
        let mut app = SlimphonicApp::for_test();
        app.grid_division = 1;
        let track = app.add_track_with_name("Keys".into());
        let midi_id = app.create_midi_clip(Some(track));
        app.stamp_clips(
            track,
            &LoadedClip::new(ClipRef::Midi(midi_id)),
            &[0.0],
            crate::edit_history::GestureEdge::Instant,
        );
        let inst = &mut app.tracks[track].midi_instances[0];
        inst.placement.length = crate::clip_placement::PlacementLength::Pinned(2.5);
        let inst_id = inst.id;
        app.move_midi_instance(track, inst_id, track, 4.4, true);
        assert_eq!(app.tracks[track].midi_instances[0].start_beat, 4.5);
        app.move_midi_instance(track, inst_id, track, 8.2, true);
        assert_eq!(app.tracks[track].midi_instances[0].start_beat, 8.0);
    }

    /// Stamp, Ctrl+drag duplicate and remove each go through one
    /// kind-agnostic call and land on the right instance list.
    #[test]
    fn place_duplicate_and_remove_dispatch_by_kind() {
        let mut app = SlimphonicApp::for_test();
        let sample_track = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("clip_kind_dispatch", 44100, 44100);
        let sample_id = app
            .create_sample_instance(sample_track, &path, 0.0)
            .unwrap();

        app.stamp_clips(
            sample_track,
            &LoadedClip::new(ClipRef::Sample(sample_id)),
            &[8.0],
            crate::edit_history::GestureEdge::Instant,
        );
        assert_eq!(app.tracks[sample_track].sample_instances.len(), 2);

        let original = app.tracks[sample_track].sample_instances[0].id;
        let copy = app.tracks[sample_track]
            .clip_instance_copy(ClipKind::Sample, original)
            .unwrap();
        let new_id = new_id();
        app.finish_duplicate_clip_instance(&LaneOwner::Track(sample_track), new_id, copy);
        assert_eq!(app.tracks[sample_track].sample_instances.len(), 3);

        app.remove_clip_instance(&LaneOwner::Track(sample_track), ClipKind::Sample, original);
        let remaining = &app.tracks[sample_track].sample_instances;
        assert_eq!(remaining.len(), 2);
        assert!(remaining.iter().all(|c| c.id != original));
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod clip_color_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use crate::InstrumentKind;

    /// A pick lands on the library clip (so every placement follows), is
    /// one undo step, and undo brings the name colour back.
    #[test]
    fn a_clip_colour_pick_is_one_undo_step_on_the_library_clip() {
        let mut app = SlimphonicApp::for_test();
        let track = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("clip_color_pick_undo", 44100, 4410);
        app.create_sample_instance(track, &path, 0.0);
        let clip = ClipRef::Sample(app.sample_library[0].id);
        let name_color = app.clip_libraries().own_color(clip).unwrap();
        assert!(!name_color.1, "starts from its name");
        let _ = std::fs::remove_file(path);

        let pick = name_color::swatch_color(2, 5);
        let depth = app.undo.undo_stack.len();
        app.set_clip_color(clip, Some(pick));
        assert_eq!(app.clip_libraries().own_color(clip), Some((pick, true)));
        assert_eq!(app.undo.undo_stack.len(), depth + 1);
        app.set_clip_color(clip, Some(pick));
        assert_eq!(
            app.undo.undo_stack.len(),
            depth + 1,
            "the same pick is no step"
        );

        app.undo();
        assert_eq!(app.clip_libraries().own_color(clip), Some(name_color));
    }

    #[test]
    fn reset_goes_back_to_the_name_colour() {
        let mut app = SlimphonicApp::for_test();
        let sample_track = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("clip_color_reset", 44100, 4410);
        app.create_sample_instance(sample_track, &path, 0.0);
        let clip = ClipRef::Sample(app.sample_library[0].id);
        let from_name = app.clip_libraries().own_color(clip).unwrap().0;
        app.set_clip_color(clip, Some(name_color::swatch_color(0, 0)));
        app.set_clip_color(clip, None);
        assert_eq!(
            app.clip_libraries().own_color(clip),
            Some((from_name, false))
        );
        let _ = std::fs::remove_file(path);
    }

    /// A MIDI clip is drawn in its track's colour: no colour of its own
    /// to offer or change.
    #[test]
    fn a_midi_clip_has_no_colour_of_its_own() {
        let mut app = SlimphonicApp::for_test();
        let track = app.add_track_with_name("Keys".into());
        let midi_id = app.create_midi_clip(Some(track));
        let clip = ClipRef::Midi(midi_id);
        assert_eq!(app.clip_libraries().own_color(clip), None);
        let depth = app.undo.undo_stack.len();
        app.set_clip_color(clip, Some(name_color::swatch_color(1, 1)));
        assert_eq!(app.undo.undo_stack.len(), depth, "nothing to change");
    }

    /// A pick on a normally neutral track (Bus, Automation, Samples, an
    /// empty Instrument) shows in its colour and undoes back to neutral.
    #[test]
    fn a_neutral_track_colour_pick_shows_and_undoes() {
        let mut app = SlimphonicApp::for_test();
        let tracks = [
            app.add_track(InstrumentKind::Bus),
            app.add_automation_track(),
            app.add_track(InstrumentKind::Sample),
            app.add_empty_instrument_track(),
        ];
        for (n, idx) in tracks.into_iter().enumerate() {
            let neutral = crate::ui::tracks::track_color(&app.tracks[idx]);
            let pick = name_color::swatch_color(n, n + 1);
            assert_ne!(neutral, pick);
            let depth = app.undo.undo_stack.len();
            app.set_track_color(idx, Some(pick));
            assert_eq!(crate::ui::tracks::track_color(&app.tracks[idx]), pick);
            assert_eq!(app.undo.undo_stack.len(), depth + 1);
            app.undo();
            assert_eq!(crate::ui::tracks::track_color(&app.tracks[idx]), neutral);
        }
    }

    #[test]
    fn a_track_colour_pick_shows_and_undoes() {
        let mut app = SlimphonicApp::for_test();
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let from_name = crate::ui::tracks::track_color(&app.tracks[synth]);
        let pick = name_color::swatch_color(4, 2);
        let depth = app.undo.undo_stack.len();
        app.set_track_color(synth, Some(pick));
        assert_eq!(crate::ui::tracks::track_color(&app.tracks[synth]), pick);
        assert_eq!(app.undo.undo_stack.len(), depth + 1);
        app.undo();
        assert_eq!(
            crate::ui::tracks::track_color(&app.tracks[synth]),
            from_name
        );
    }
}
