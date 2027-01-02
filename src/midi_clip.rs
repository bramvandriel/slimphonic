//! A MIDI clip's data model: `MidiClip` (a library clip's notes, its
//! controller curves and the piano roll's per-clip view state),
//! `MidiNote`, and note naming. The audio engine, automation, MIDI I/O and
//! the project file build on it; the editor itself is `piano_roll.rs`.

use crate::automation::{
    evaluate_track, AutomationPoint, PlacedAutomationClip, PlacedAutomationTrack, HOLD_BEATS,
};
use crate::midi_performance::Performance;
use crate::time_signature::TimeSignature;
use std::collections::HashSet;
use std::sync::Arc;

/// A per-note expression the piano roll can set (CLAP note expressions).
/// Release velocity is not one of these: it is a plain `MidiNote` field.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum NoteExpressionKind {
    Pan,
    Tuning,
    Pressure,
    /// MPE's timbre (CC74), 0..1 with 0.5 neutral.
    Brightness,
}

impl NoteExpressionKind {
    /// The kinds that can change inside a note; Pan is one value per note.
    pub const CURVED: [NoteExpressionKind; 3] = [
        NoteExpressionKind::Tuning,
        NoteExpressionKind::Pressure,
        NoteExpressionKind::Brightness,
    ];

    pub const ALL: [NoteExpressionKind; 4] = [
        NoteExpressionKind::Pan,
        NoteExpressionKind::Tuning,
        NoteExpressionKind::Pressure,
        NoteExpressionKind::Brightness,
    ];

    /// The neutral value: a note at it stores and sends nothing.
    pub fn default_value(self) -> f32 {
        match self {
            NoteExpressionKind::Brightness => 0.5,
            _ => 0.0,
        }
    }

    /// The inclusive value range: pan -1 (left)..1 (right), tuning in
    /// semitones, pressure and brightness 0..1.
    pub fn range(self) -> (f32, f32) {
        match self {
            NoteExpressionKind::Pan => (-1.0, 1.0),
            NoteExpressionKind::Tuning => (-48.0, 48.0),
            NoteExpressionKind::Pressure | NoteExpressionKind::Brightness => (0.0, 1.0),
        }
    }

    /// How far a recorded value may stray from the last kept point before
    /// it is worth a point of its own: just under what the controller's
    /// resolution can tell apart.
    pub fn thin_tolerance(self) -> f32 {
        match self {
            NoteExpressionKind::Tuning => 0.01,
            NoteExpressionKind::Pressure | NoteExpressionKind::Brightness => 1.0 / 254.0,
            NoteExpressionKind::Pan => 0.005,
        }
    }

    /// The name the project file stores.
    pub fn name(self) -> &'static str {
        match self {
            NoteExpressionKind::Pan => "pan",
            NoteExpressionKind::Tuning => "tuning",
            NoteExpressionKind::Pressure => "pressure",
            NoteExpressionKind::Brightness => "brightness",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// A CC74 value as a Brightness: 0..64 maps to 0..0.5 and 64..127 to 0.5..1, so the
/// controller's centre, 64, is exactly the neutral 0.5.
pub fn brightness_from_cc74(cc: u8) -> f32 {
    let cc = f32::from(cc.min(127));
    if cc <= 64.0 {
        cc / 128.0
    } else {
        0.5 + (cc - 64.0) / 126.0
    }
}

/// The CC74 value nearest a Brightness (the inverse of `brightness_from_cc74`).
pub fn cc74_from_brightness(brightness: f32) -> u8 {
    let b = brightness.clamp(0.0, 1.0);
    let cc = if b <= 0.5 {
        b * 128.0
    } else {
        64.0 + (b - 0.5) * 126.0
    };
    cc.round() as u8
}

/// One value of a note expression, `offset_beats` from the note's start.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ExpressionPoint {
    pub offset_beats: f32,
    pub value: f32,
}

/// One expression of a note. Today every lane writes exactly one point at
/// offset 0; a curve later is more points, sorted by offset, and nothing
/// else changes shape. Always at least one point.
#[derive(Clone, PartialEq, Debug)]
pub struct NoteExpression {
    pub kind: NoteExpressionKind,
    pub points: Vec<ExpressionPoint>,
}

/// The most points a recorded curve keeps; `NoteExpression::thin` coarsens
/// its tolerance until a curve fits.
pub const MAX_EXPRESSION_POINTS: usize = 512;

impl NoteExpression {
    /// Whether the value changes inside the note. Such a curve is recorded, not edited.
    pub fn is_curve(&self) -> bool {
        self.points.len() > 1
    }

    /// The points of the stretch from `from` beats into the note, `length` long: the value
    /// in force at `from` opens it, later points shift, those at or past the end go. A
    /// negative `from` leaves the curve where it was, its first value held before it.
    pub fn cut(&self, from: f32, length: f32) -> Vec<ExpressionPoint> {
        let open = ExpressionPoint {
            offset_beats: 0.0,
            value: self.value_at(from),
        };
        // The first point's value is the opening one wherever it lands.
        let later = self.points.iter().skip(1);
        let later = later
            .filter(|p| p.offset_beats > from && p.offset_beats - from < length)
            .map(|p| ExpressionPoint {
                offset_beats: p.offset_beats - from,
                value: p.value,
            });
        std::iter::once(open).chain(later).collect()
    }

    /// Nothing but the neutral value: a note stores no entry for it.
    pub fn is_neutral(&self) -> bool {
        let neutral = self.kind.default_value();
        self.points.iter().all(|p| p.value == neutral)
    }

    /// The value at `offset_beats`: the last point at or before it (a step
    /// curve; the first point is at offset 0, so before it is that value too).
    pub fn value_at(&self, offset_beats: f32) -> f32 {
        let after = self
            .points
            .partition_point(|p| p.offset_beats <= offset_beats);
        match after {
            0 => self
                .points
                .first()
                .map_or(self.kind.default_value(), |p| p.value),
            n => self.points[n - 1].value,
        }
    }

    /// Drops every point within `tolerance` of the last kept value, keeping
    /// the first and the last; while still over `MAX_EXPRESSION_POINTS`
    /// the tolerance doubles and it goes again.
    pub fn thin(&mut self, tolerance: f32) {
        let mut tolerance = tolerance.max(f32::MIN_POSITIVE);
        loop {
            let Some(last) = self.points.len().checked_sub(1) else {
                return;
            };
            let mut kept: Vec<ExpressionPoint> = Vec::with_capacity(self.points.len());
            for (i, p) in self.points.iter().enumerate() {
                let keep = match kept.last() {
                    None => true,
                    Some(k) => i == last || (p.value - k.value).abs() > tolerance,
                };
                if keep {
                    kept.push(*p);
                }
            }
            self.points = kept;
            if self.points.len() <= MAX_EXPRESSION_POINTS {
                return;
            }
            tolerance *= 2.0;
        }
    }
}

/// A note's expression values at its start: `None` where the note
/// is at the default (nothing is sent).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ExpressionValues {
    pub pan: Option<f32>,
    pub tuning: Option<f32>,
    pub pressure: Option<f32>,
    pub brightness: Option<f32>,
}

impl ExpressionValues {
    /// Reads the value at the note's start of each expression `note` has.
    pub fn of(note: &MidiNote) -> Self {
        use NoteExpressionKind as K;
        let get = |k| note.has_expression(k).then(|| note.expression(k));
        Self {
            pan: get(K::Pan),
            tuning: get(K::Tuning),
            pressure: get(K::Pressure),
            brightness: get(K::Brightness),
        }
    }

    /// The set expressions in a fixed order (pan, tuning, pressure, brightness).
    pub fn for_each(&self, mut f: impl FnMut(NoteExpressionKind, f32)) {
        use NoteExpressionKind as K;
        for (kind, value) in [
            (K::Pan, self.pan),
            (K::Tuning, self.tuning),
            (K::Pressure, self.pressure),
            (K::Brightness, self.brightness),
        ] {
            if let Some(v) = value {
                f(kind, v);
            }
        }
    }
}

/// The release velocity of a note nobody set: the MIDI convention for an
/// unspecified note-off velocity.
pub const DEFAULT_RELEASE_VELOCITY: u8 = 64;

/// One note within a `MidiClip`, in beats relative to the clip's start.
#[derive(Clone, PartialEq, Debug)]
pub struct MidiNote {
    /// Stable identity independent of position in `notes`, so a selection
    /// survives edits elsewhere in the list.
    pub id: u64,
    pub note: u8,
    pub start_beat: f32,
    pub length_beats: f32,
    /// Attack velocity, 0..=127.
    pub velocity: u8,
    /// Note-off velocity, 0..=127; sent on the note-off and stored in the
    /// SMF note-off.
    pub release_velocity: u8,
    /// Only the expressions that differ from their default (empty for most
    /// notes).
    pub expressions: Vec<NoteExpression>,
}

impl MidiNote {
    /// The expression's value at the note's start, or its default.
    pub fn expression(&self, kind: NoteExpressionKind) -> f32 {
        self.expressions
            .iter()
            .find(|e| e.kind == kind)
            .and_then(|e| e.points.first())
            .map_or(kind.default_value(), |p| p.value)
    }

    pub fn has_expression(&self, kind: NoteExpressionKind) -> bool {
        self.expressions.iter().any(|e| e.kind == kind)
    }

    /// Sets the value at the note's start (clamped to the kind's range);
    /// the default value removes the entry.
    pub fn set_expression(&mut self, kind: NoteExpressionKind, value: f32) {
        let (lo, hi) = kind.range();
        let value = if value.is_nan() {
            kind.default_value()
        } else {
            value.clamp(lo, hi)
        };
        if value == kind.default_value() {
            self.expressions.retain(|e| e.kind != kind);
            return;
        }
        let point = ExpressionPoint {
            offset_beats: 0.0,
            value,
        };
        match self.expressions.iter_mut().find(|e| e.kind == kind) {
            Some(e) => e.points = vec![point],
            None => self.expressions.push(NoteExpression {
                kind,
                points: vec![point],
            }),
        }
    }
}

impl MidiNote {
    /// Makes the note the stretch from clip beat `start_beat`, `length_beats` long, its curves
    /// cropped to it: what stays plays where it did.
    pub fn crop(&mut self, start_beat: f32, length_beats: f32) {
        let from = start_beat - self.start_beat;
        self.start_beat = start_beat;
        self.length_beats = length_beats;
        for e in &mut self.expressions {
            e.points = e.cut(from, length_beats);
        }
        self.expressions.retain(|e| !e.is_neutral());
    }

    /// Glue's curves: where either note has one of a kind, `next`'s follows this note's from
    /// where it starts, a note without that kind holding the neutral value.
    pub fn join_curves(&mut self, next: &MidiNote) {
        let at = next.start_beat - self.start_beat;
        for kind in NoteExpressionKind::CURVED {
            let of = |n: &MidiNote| n.expressions.iter().find(|e| e.kind == kind).cloned();
            let both = [of(self), of(next)];
            if both.iter().flatten().any(NoteExpression::is_curve) {
                let [mut points, later] = both.map(|e| {
                    let neutral = || {
                        vec![ExpressionPoint {
                            offset_beats: 0.0,
                            value: kind.default_value(),
                        }]
                    };
                    e.map_or_else(neutral, |e| e.points)
                });
                points.retain(|p| p.offset_beats < at);
                points.extend(later.into_iter().map(|p| ExpressionPoint {
                    offset_beats: p.offset_beats + at,
                    ..p
                }));
                points.dedup_by(|later, kept| later.value == kept.value);
                let mut joined = NoteExpression { kind, points };
                joined.thin(kind.thin_tolerance());
                self.expressions.retain(|e| e.kind != kind);
                self.expressions.push(joined);
            }
        }
        self.expressions.retain(|e| !e.is_neutral());
    }
}

#[cfg(test)]
impl MidiNote {
    /// The note with a curve of `kind` through the (offset, value) `points`.
    pub fn with_curve(mut self, kind: NoteExpressionKind, points: &[(f32, f32)]) -> Self {
        let points = points.iter().map(|&(offset_beats, value)| ExpressionPoint {
            offset_beats,
            value,
        });
        self.expressions.push(NoteExpression {
            kind,
            points: points.collect(),
        });
        self
    }
}

/// The piano roll's Ghost notes toggle: off, on, or on with each ghost also an octave up and
/// down (view state, never saved).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GhostNotes {
    Off,
    #[default]
    On,
    Expand,
}

impl GhostNotes {
    /// The state a click or the shortcut moves to: Off, On, Expand, Off.
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::On,
            Self::On => Self::Expand,
            Self::Expand => Self::Off,
        }
    }

    pub fn shown(self) -> bool {
        self != Self::Off
    }
}

/// Which vertical axis the piano roll's note grid shows, one tab each: every semitone, or only
/// the notes of the song's scale (`piano_roll::pitch_axis`). Saved with the clip; not an undo step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PitchView {
    #[default]
    Piano,
    Scale,
}

/// A named, reusable region of MIDI notes in the project's library,
/// independent of any track. Placing it creates a `MidiClipInstance`
/// referencing it by id, so editing once updates every instance. Carries
/// its own piano-roll view state and its own undo/redo history.
#[derive(Clone)]
pub struct MidiClip {
    /// Stable identity; the editor window and every instance key off it.
    pub id: u64,
    pub name: String,
    pub notes: crate::versioned::Versioned<Vec<MidiNote>>,
    pub show_piano_roll: bool,
    pub default_length: f32,
    /// Velocity for a freshly placed note, carried over from the last one.
    pub default_velocity: u8,
    pub grid_division: u32,
    /// Whether `grid_division` was seeded from the main window's grid on
    /// the first open (`seed_grid_on_first_open`); after that the clip's
    /// own setting stands.
    pub grid_seeded: bool,
    pub needs_scroll_reset: bool,
    pub visible_bars: f32,
    /// The note grid's own pixel width the last time `visible_bars` was
    /// measured against it (`0.0`: not measured yet) — lets `draw_panel`
    /// detect a real resize and rescale `visible_bars` to hold the same
    /// beats-per-pixel zoom rather than restretching the same bar count
    /// across the new width (`ui::preserve_zoom_across_resize`). Not
    /// persisted: a freshly opened/reloaded clip just measures fresh on
    /// its first frame.
    pub last_grid_width_px: f32,
    pub scroll_beats: f32,
    pub history: crate::edit_history::EditHistory<UndoSnapshot>,
    /// Next note id, never reused.
    pub next_note_id: u64,
    /// Selected note ids; transient, stale ids are harmless.
    pub selected_notes: HashSet<u64>,
    /// The selected ids at the release of a box drag made with precision held; the selection
    /// box is tight only while it equals `selected_notes`. Transient, not an undo step.
    pub tight_box: Option<HashSet<u64>>,
    /// How other tracks' parallel clips show as ghost outlines.
    pub ghost_notes: GhostNotes,
    /// The tab the piano roll opens on; saved in the project, never an undo step.
    pub pitch_view: PitchView,
    /// Whether the piano roll fills each note where and how it plays (the performance
    /// panel's "Played view"); view state, never saved or undone.
    pub show_played_view: bool,
    /// Whether the piano roll shows its performance pane (the toolbar's Performance button);
    /// view state like `show_played_view`: never saved, undone or copied into what plays.
    pub show_performance_pane: bool,
    /// The loop's end marker in beats from the clip's start; `0.0` means
    /// no loop. See [`MidiClip::loop_region`] for what a placed instance
    /// plays with it.
    pub loop_end: f32,
    /// The loop's start marker, `0.0` (the clip's start) until dragged;
    /// only meaningful while `loop_end` is set.
    pub loop_start: f32,
    /// Set only by `create_midi_clip`, cleared when its piano roll first
    /// closes: a clip still empty then is discarded (an accidental click).
    /// `false` for every other clip, which must never vanish.
    pub discard_if_closed_empty: bool,
    /// Which track's instrument the editor previews through; `None` means
    /// the first track placing this clip. Not persisted.
    pub preview_track_id: Option<u64>,
    /// The placement (track id, instance id) the editor maps the clip's
    /// beats through; `None` when opened without one (`ClipTime::resolve`
    /// then takes the earliest placement). Runtime only, cleared on close.
    pub editor_instance: Option<(u64, u64)>,
    /// The editor ruler's selected play range, clip-local beats, start <
    /// end. Runtime only, cleared on close.
    pub play_range: Option<(f32, f32)>,
    /// The editor's own playhead, clip-local beats. Runtime only.
    pub editor_playhead: f32,
    /// F1 toggles this; Esc or F1 again closes it. See `SHORTCUTS`.
    pub show_shortcuts_help: bool,
    /// CC, pitch-bend and mod-wheel curves, one per target at most: they travel with the clip
    /// and play through whatever instrument plays it.
    pub controllers: Vec<ControllerCurve>,
    /// What the piano roll's bottom pane shows: a per-note value lane or one controller.
    pub lower_lane: LowerLane,
    /// `Some` when the clip's content is computed: `notes`, `loop_start` (0) and
    /// `loop_end` (the cycle) are then a cache `rerender_generator` rewrites, and
    /// nothing else may edit them.
    pub(crate) generator: Option<crate::midi_generator::Generator>,
    /// The generator's loaded preset, as its preset bar shows it.
    pub(crate) bar: crate::ui::preset_ui::BarSnapshot,
    /// The meter the generator was last rendered in, part of the same cache:
    /// its natural length counts in that meter's bars and beat units.
    pub(crate) generator_meter: TimeSignature,
    /// The generator editor's own undo, apart from the piano roll's `history`.
    pub(crate) generator_history:
        crate::edit_history::EditHistory<crate::midi_generator::GeneratorEntry>,
    /// How the written notes are played (`midi_performance.rs`).
    pub(crate) performance: Performance,
    /// Whether the notes skip the track's MIDI effects; read only while the performance is on
    /// ([`Self::bypasses_midi_effects`]). Off by default: the track's effects apply.
    pub(crate) skips_midi_effects: bool,
    /// Which written notes are the root of their chord, for Protect root ([`Self::root_flags`]).
    pub(crate) root_cache: crate::midi_performance::RootCache,
}

/// Which MIDI concept a controller curve drives; deliberately not a
/// `ParameterId`, so a clip never points at a specific track/plugin.
/// `ModWheel` is its own variant only so the picker can offer it by name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MidiAutomationTarget {
    Cc(u8),
    PitchBend,
    ModWheel,
}

/// The picker's named controllers, in menu order. Mod Wheel (1) is listed too, but
/// the picker offers it as its own `ModWheel` target, never as `Cc(1)`.
pub(crate) const NAMED_CCS: [(u8, &str); 17] = [
    (1, "Mod Wheel"),
    (2, "Breath"),
    (4, "Foot Controller"),
    (5, "Portamento Time"),
    (7, "Channel Volume"),
    (10, "Pan"),
    (11, "Expression"),
    (64, "Sustain Pedal"),
    (65, "Portamento On/Off"),
    (66, "Sostenuto"),
    (67, "Soft Pedal"),
    (71, "Resonance (Timbre)"),
    (72, "Release Time"),
    (73, "Attack Time"),
    (74, "Cutoff (Brightness)"),
    (91, "Reverb Send"),
    (93, "Chorus Send"),
];

/// The standard name of controller `n`, if the picker lists one.
pub(crate) fn cc_name(n: u8) -> Option<&'static str> {
    NAMED_CCS
        .iter()
        .find(|(c, _)| *c == n)
        .map(|(_, name)| *name)
}

/// Whether a lane may drive controller `n`: not Bank Select (0, 32), Data Entry (6, 38),
/// the RPN/NRPN selects and increments (96..=101) or channel mode messages (120..=127).
pub(crate) fn cc_is_automatable(n: u8) -> bool {
    !matches!(n, 0 | 6 | 32 | 38 | 96..=101 | 120..)
}

impl MidiAutomationTarget {
    pub fn label(&self) -> String {
        match self {
            MidiAutomationTarget::Cc(n) => match cc_name(*n) {
                Some(name) => format!("CC {n} {name}"),
                None => format!("CC {n}"),
            },
            MidiAutomationTarget::PitchBend => "Pitch Bend".to_string(),
            MidiAutomationTarget::ModWheel => "Mod Wheel".to_string(),
        }
    }

    /// The lane's corner label, short enough for the key column. The one place the
    /// short names live.
    pub fn short_label(&self) -> String {
        match self {
            MidiAutomationTarget::Cc(n) => format!("CC {n}"),
            MidiAutomationTarget::PitchBend => "Pitch".to_string(),
            MidiAutomationTarget::ModWheel => "Mod".to_string(),
        }
    }
}

/// What the piano roll's bottom pane edits. Runtime state per clip, never saved.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(crate) enum LowerLane {
    #[default]
    Velocity,
    Release,
    Expression(NoteExpressionKind),
    Automation(MidiAutomationTarget),
}

impl LowerLane {
    /// The corner label, short enough for the key column.
    pub fn short_label(&self) -> String {
        match self {
            LowerLane::Velocity => "Vel".to_string(),
            LowerLane::Release => "Rel".to_string(),
            LowerLane::Expression(NoteExpressionKind::Pan) => "Pan".to_string(),
            // Only Pan and Tuning have a lane.
            LowerLane::Expression(_) => "Tune".to_string(),
            LowerLane::Automation(t) => t.short_label(),
        }
    }
}

/// One controller's curve in a clip: points in clip content beats, values 0..100, never empty.
/// Shared, so playback and undo hand it on without copying; an edit replaces it.
#[derive(Clone, PartialEq)]
pub(crate) struct ControllerCurve {
    pub target: MidiAutomationTarget,
    pub points: Arc<[AutomationPoint]>,
}

/// A curve of straight segments through `points` (beat, value), for tests.
#[cfg(test)]
pub(crate) fn curve(target: MidiAutomationTarget, points: &[(f32, f32)]) -> ControllerCurve {
    let point = |(i, &(time_beats, value)): (usize, &(f32, f32))| AutomationPoint {
        id: i as u64 + 1,
        time_beats,
        value,
        tension: 0.0,
    };
    ControllerCurve {
        target,
        points: points.iter().enumerate().map(point).collect(),
    }
}

impl ControllerCurve {
    /// The curve as a placement at beat `at` playing `segments` places it, one piece per
    /// stretch. Looped passes that overlap another placement fade one by one (accepted).
    pub(crate) fn placed<'a>(
        &'a self,
        at: f32,
        segments: &'a [ContentSegment],
    ) -> impl Iterator<Item = PlacedAutomationClip> + Clone + 'a {
        segments.iter().map(move |s| {
            let length = s.content_end - s.content_start;
            let points = self.points.clone();
            PlacedAutomationClip::placed(at + s.offset, s.content_start, length, points)
        })
    }
}

/// What playback of `parts` (beat of the new clip, curves, stretches) gives, as one clip's
/// straight points: 32 steps (a full bend stays within 1 %) between any piece's edges and points. Before its first
/// piece Pitch Bend rests at the centre.
pub(crate) fn controllers_over(
    parts: &[(f32, &[ControllerCurve], Vec<ContentSegment>)],
) -> Vec<ControllerCurve> {
    let mut pieces: Vec<(MidiAutomationTarget, Vec<PlacedAutomationClip>)> = Vec::new();
    for (at, controllers, segments) in parts {
        for curve in *controllers {
            let placed = curve.placed(*at, segments);
            match pieces.iter_mut().find(|p| p.0 == curve.target) {
                Some((_, clips)) => clips.extend(placed),
                None => pieces.push((curve.target, placed.collect())),
            }
        }
    }
    let heard = |(target, clips): (_, Vec<PlacedAutomationClip>)| {
        let track = PlacedAutomationTrack::new(None, clips);
        let mut breaks = Vec::new();
        for c in &track.clips {
            let (from, to) = (c.start_beats, c.start_beats + c.length_beats);
            // A hair before an edge too: the value may jump there.
            breaks.extend([(from - HOLD_BEATS).max(0.0), from, to - HOLD_BEATS, to]);
            let inside = c.points.iter().map(|p| c.origin_beats + p.time_beats);
            breaks.extend(inside.filter(|&t| t > from && t < to));
        }
        breaks.sort_by(f32::total_cmp);
        breaks.dedup();
        let steps = (breaks.windows(2))
            .flat_map(|w| (0..32).map(move |k| w[0] + (w[1] - w[0]) * k as f32 / 32.0));
        let start = track.clips.first().map_or(0.0, |c| c.start_beats);
        let rest = (target == MidiAutomationTarget::PitchBend && start > HOLD_BEATS)
            .then_some([(0.0, 50.0), (start - HOLD_BEATS, 50.0)]);
        let sampled = (steps.chain(breaks.last().copied()))
            .filter_map(|t| Some((t, evaluate_track(&track, t)?)));
        let mut points: Vec<AutomationPoint> = Vec::new();
        for (time_beats, value) in rest.into_iter().flatten().chain(sampled) {
            // The middle of three on a line goes.
            if let [.., a, b] = &points[..] {
                let run = (b.time_beats - a.time_beats) / (time_beats - a.time_beats);
                if (a.value + (value - a.value) * run - b.value).abs() < 1e-3 {
                    points.pop();
                }
            }
            points.push(AutomationPoint {
                id: points.last().map_or(1, |p| p.id + 1),
                time_beats,
                value,
                tension: 0.0,
            });
        }
        ControllerCurve {
            target,
            points: points.into(),
        }
    };
    pieces.into_iter().map(heard).collect()
}

impl MidiClip {
    /// On the editor's first open, take the main window's grid so the two
    /// agree, but never coarser than 1/4 (a note grid of whole or half
    /// notes is useless to edit on): a finer main grid (8, or a triplet 6 or
    /// 12) is kept, the 1/4 triplet (3) becomes 6, anything coarser becomes
    /// 4. A later change in either stays local to it.
    pub fn seed_grid_on_first_open(&mut self, daw_grid_division: u32) {
        if !self.grid_seeded {
            self.grid_division = match daw_grid_division {
                3 => 6,
                d if d < 4 => 4,
                d => d,
            };
            self.grid_seeded = true;
        }
    }

    /// A copy for an undo checkpoint: the content and view state, but not the two editor
    /// histories, which stay with the live clip (`restore_snapshot`). Every field is named so
    /// a new one must choose.
    pub(crate) fn snapshot_clone(&self) -> Self {
        Self {
            id: self.id,
            name: self.name.clone(),
            notes: self.notes.clone(),
            show_piano_roll: self.show_piano_roll,
            default_length: self.default_length,
            default_velocity: self.default_velocity,
            grid_division: self.grid_division,
            grid_seeded: self.grid_seeded,
            needs_scroll_reset: self.needs_scroll_reset,
            visible_bars: self.visible_bars,
            last_grid_width_px: self.last_grid_width_px,
            scroll_beats: self.scroll_beats,
            history: crate::edit_history::EditHistory::new(),
            next_note_id: self.next_note_id,
            selected_notes: self.selected_notes.clone(),
            tight_box: self.tight_box.clone(),
            ghost_notes: self.ghost_notes,
            pitch_view: self.pitch_view,
            show_played_view: self.show_played_view,
            show_performance_pane: self.show_performance_pane,
            loop_end: self.loop_end,
            loop_start: self.loop_start,
            discard_if_closed_empty: self.discard_if_closed_empty,
            preview_track_id: self.preview_track_id,
            editor_instance: self.editor_instance,
            play_range: self.play_range,
            editor_playhead: self.editor_playhead,
            show_shortcuts_help: self.show_shortcuts_help,
            controllers: self.controllers.clone(),
            lower_lane: self.lower_lane,
            generator: self.generator.clone(),
            bar: self.bar.clone(),
            generator_meter: self.generator_meter,
            generator_history: crate::edit_history::EditHistory::new(),
            performance: self.performance.clone(),
            skips_midi_effects: self.skips_midi_effects,
            root_cache: self.root_cache.clone(),
        }
    }

    pub fn new(id: u64, name: String) -> Self {
        Self {
            id,
            name,
            notes: Default::default(),
            show_piano_roll: false,
            default_length: 1.0,
            default_velocity: 100,
            grid_division: 4, // until the first open seeds it from the main grid
            grid_seeded: false,
            needs_scroll_reset: true,
            // 3x more zoomed in than the full song: the full span read as
            // too many bars for one clip.
            visible_bars: crate::audio::TIMELINE_BARS as f32 / 3.0,
            last_grid_width_px: 0.0,
            scroll_beats: 0.0,
            history: crate::edit_history::EditHistory::new(),
            next_note_id: 1,
            selected_notes: HashSet::new(),
            tight_box: None,
            ghost_notes: GhostNotes::default(),
            pitch_view: PitchView::default(),
            show_played_view: true,
            show_performance_pane: false,
            loop_end: 0.0,
            loop_start: 0.0,
            discard_if_closed_empty: false,
            preview_track_id: None,
            editor_instance: None,
            play_range: None,
            editor_playhead: 0.0,
            show_shortcuts_help: false,
            controllers: Vec::new(),
            lower_lane: LowerLane::Velocity,
            generator: None,
            bar: Default::default(),
            generator_meter: TimeSignature::COMMON,
            generator_history: crate::edit_history::EditHistory::new(),
            performance: Performance::new(id),
            skips_midi_effects: false,
            root_cache: Default::default(),
        }
    }

    /// Renders the generator into `notes` (ids from the clip's own counter),
    /// `loop_start = 0`, `loop_end = cycle`. A no-op on a plain clip; view state
    /// stays as it is.
    pub(crate) fn rerender_generator(&mut self, ts: TimeSignature) {
        let Some(generator) = &self.generator else {
            return;
        };
        let ts = generator_meter(ts);
        let rendered = generator.render(ts, &mut self.next_note_id);
        self.generator_meter = ts;
        *self.notes = rendered.notes;
        self.loop_start = 0.0;
        self.loop_end = rendered.cycle_beats;
    }

    /// The notes for a writer that is not the piano roll; a generator clip's notes
    /// are its renderer's alone.
    pub(crate) fn notes_mut(&mut self) -> &mut Vec<MidiNote> {
        debug_assert!(
            self.generator.is_none(),
            "a generator clip's notes are rendered"
        );
        &mut self.notes
    }

    /// Sets both loop markers for a writer that is not the piano roll.
    pub(crate) fn set_loop_markers(&mut self, start: f32, end: f32) {
        debug_assert!(
            self.generator.is_none(),
            "a generator clip's loop is its cycle"
        );
        self.loop_start = start;
        self.loop_end = end;
    }

    /// The clip's length: the last note's end rounded up to a whole bar of the song's meter,
    /// at least one bar (its `.mid` file pads to 4-beat bars whatever the meter).
    ///
    /// A generator clip's is the smallest multiple of its cycle that is at least
    /// one bar and a whole number of beat units, so the loops it fills stay whole
    /// and its end lands on a beat; both in the meter it was rendered in
    /// (`generator_meter`, which `rerender_generator` keeps current), so
    /// `beats_per_bar` is not read for it.
    pub fn length_beats(&self, beats_per_bar: f32) -> f32 {
        if self.generator.is_some() && self.loop_end > 0.0 {
            return generator_length(self.loop_end, self.generator_meter);
        }
        let beats_per_bar = beats_per_bar.max(0.25);
        let last_end = self
            .notes
            .iter()
            .map(|n| n.start_beat + n.length_beats)
            .fold(0.0f32, f32::max);
        (last_end / beats_per_bar).ceil().max(1.0) * beats_per_bar
    }

    /// Everything `instance_curved_notes` reads from this clip, and how its notes are played
    /// (the performance settings, the MIDI effects choice), as one number: equal keys mean
    /// the clip plays the same notes for the same placement. A new field it reads joins here.
    /// The project's `key` joins only while the clip reads it (`Performance::reads_key`).
    pub(crate) fn expansion_key(&self, key: NoteKey, hasher: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        self.notes.generation().hash(hasher);
        self.loop_start.to_bits().hash(hasher);
        self.loop_end.to_bits().hash(hasher);
        self.generator_meter.hash(hasher);
        self.generator.as_ref().map(|g| g.phase()).hash(hasher);
        self.performance.hash_into(hasher);
        self.performance.hash_key_into(key, hasher);
        self.skips_midi_effects.hash(hasher);
    }

    /// Whether this clip's played notes go around the track's MIDI effects: its flag, but only
    /// while the performance is on, so a plain clip (a generator clip among them) always goes
    /// through them.
    pub(crate) fn bypasses_midi_effects(&self) -> bool {
        self.performance.enabled && self.skips_midi_effects
    }

    /// Whether each written note is the root of its chord in `key`
    /// (`midi_performance::root_flags`), named once per change of the notes, the loop
    /// markers or the key.
    pub(crate) fn root_flags(&self, key: NoteKey) -> std::sync::Arc<[bool]> {
        let key = crate::midi_performance::chord_key(key);
        let cache_key = (
            self.notes.generation(),
            self.loop_start.to_bits(),
            self.loop_end.to_bits(),
            key,
        );
        self.root_cache.get(cache_key, || {
            crate::midi_performance::root_flags(&self.notes, self.loop_region(), key)
        })
    }

    /// The piano roll's state as a history entry: what an undo or redo step leaves behind.
    pub(crate) fn history_entry(&self) -> UndoSnapshot {
        UndoSnapshot {
            notes: Vec::clone(&self.notes),
            selected: self.selected_notes.clone(),
            loop_markers: Some(self.loop_markers()),
            performance: Some((self.performance.clone(), self.skips_midi_effects)),
            controllers: Some(self.controllers.clone()),
        }
    }

    /// Takes one step on the piano roll's history, putting back what the entry holds.
    pub(crate) fn step_history(&mut self, step: crate::edit_history::UndoStep) {
        let current = self.history_entry();
        let entry = match step {
            crate::edit_history::UndoStep::Undo => self.history.undo(current),
            crate::edit_history::UndoStep::Redo => self.history.redo(current),
        };
        let Some(entry) = entry else {
            return;
        };
        *self.notes = entry.notes;
        self.selected_notes = entry.selected;
        if let Some((start, end)) = entry.loop_markers {
            self.loop_start = start;
            self.loop_end = end;
        }
        if let Some((performance, skips_midi_effects)) = entry.performance {
            self.performance = performance;
            self.skips_midi_effects = skips_midi_effects;
        }
        if let Some(controllers) = entry.controllers {
            self.controllers = controllers;
        }
    }

    /// The clip's loop, if it has one; see [`LoopRegion`].
    pub(crate) fn loop_region(&self) -> Option<LoopRegion> {
        LoopRegion::new(self.loop_start, self.loop_end)
    }

    /// Both loop markers, for an undo entry.
    pub(crate) fn loop_markers(&self) -> (f32, f32) {
        (self.loop_start, self.loop_end)
    }
}

/// The meter a generator renders in: the numerator held to 1..=16 so a bar
/// (and the 16-bar cycle cap) stays bounded.
fn generator_meter(ts: TimeSignature) -> TimeSignature {
    TimeSignature::new(ts.num.clamp(1, 16), ts.den)
}

/// See [`MidiClip::length_beats`]: worked in 24ths of a quarter (the
/// generators' tick), where a rendered cycle is an integer.
fn generator_length(cycle_beats: f32, ts: TimeSignature) -> f32 {
    const TICKS: f32 = crate::midi_generator::TICKS_PER_BEAT as f32;
    let cycle = (cycle_beats * TICKS).round().max(1.0) as u64;
    let bar = ts.bar_ticks(crate::midi_generator::TICKS_PER_BEAT) as u64;
    let beat = ((ts.beat_unit() * TICKS as f64).round() as u64).max(1);
    // At most a bar's worth of cycles, times the beat's: far inside this bound.
    let multiple = (1..=bar * beat)
        .map(|m| m * cycle)
        .find(|len| *len >= bar && len % beat == 0)
        .unwrap_or(cycle);
    multiple as f32 / TICKS
}

/// The length a freshly dropped `kind` template's clip will have, for the
/// lane's landing preview before the clip exists.
pub(crate) fn template_length_beats(
    kind: crate::midi_generator::GeneratorKind,
    ts: TimeSignature,
) -> f32 {
    let ts = generator_meter(ts);
    let rendered = kind.init().render(ts, &mut 0);
    generator_length(rendered.cycle_beats, ts)
}

/// The shortest loop the markers allow, in beats: short enough that a
/// handle drag doesn't jump in whole bars.
pub(crate) const MIN_LOOP_BEATS: f32 = 1.0;

/// A clip's loop `[start, end)` in content beats. A placed instance
/// plays its content once up to `end`, then repeats `[start, end)` for
/// the rest of its window (Ableton's model: the part before `start` is
/// an intro heard once). With `start == 0` this is plain "repeat the
/// first `end` beats".
///
/// Cropping an instance from the left moves where it starts reading
/// (its `trim_start`), never the markers: with `trim < end` it plays
/// `[trim, end)` once and then loops `[start, end)` (a crop inside the
/// loop starts mid-loop, as Ableton's start marker does). Once the crop
/// reaches `end` the loop is cropped away and the content after it plays
/// straight through.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct LoopRegion {
    pub start: f32,
    pub end: f32,
}

impl LoopRegion {
    /// Shortest loop honoured when the markers come from a file: a
    /// degenerate one would tile a window into millions of copies.
    const MIN_PERIOD: f32 = 1.0 / 64.0;

    /// `None` without an end marker; a start past `end` is pulled back.
    /// `None` too where `MIN_PERIOD` isn't representable (an infinite end,
    /// or one so far out that `end - MIN_PERIOD` rounds back to `end`).
    pub(crate) fn new(start: f32, end: f32) -> Option<Self> {
        if !end.is_finite() || end <= 0.0 {
            return None;
        }
        let end = end.max(Self::MIN_PERIOD);
        let start = if start.is_nan() {
            0.0
        } else {
            start.clamp(0.0, end - Self::MIN_PERIOD)
        };
        let region = Self { start, end };
        (region.period() > 0.0).then_some(region)
    }

    fn period(&self) -> f32 {
        self.end - self.start
    }

    /// Whether an instance cropped to `trim` still loops.
    fn applies_at(&self, trim: f32) -> bool {
        trim < self.end
    }
}

/// One stretch of an instance's window that reads its content straight
/// through: from `offset` (beats from the instance's own start) it plays
/// content `[content_start, content_end)`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct ContentSegment {
    pub offset: f32,
    pub content_start: f32,
    pub content_end: f32,
}

/// The content beat an instance cropped to `trim` plays at `offset`
/// beats from its own start. The single definition behind
/// [`content_segments`]; see [`LoopRegion`] for the model.
pub(crate) fn content_beat_at(trim: f32, region: Option<LoopRegion>, offset: f32) -> f32 {
    let x = trim + offset.max(0.0);
    match region {
        Some(r) if r.applies_at(trim) && x >= r.end => r.start + (x - r.end).rem_euclid(r.period()),
        _ => x,
    }
}

/// An instance's window of `window_len` beats, cropped to `trim`, as the
/// straight-through stretches it plays: the first from `trim`, then (while
/// looping) one per loop pass. Both playback (`expand_notes`) and the
/// Tracks pane's drawing (`loop_marker_offsets`) are built on this, so
/// what is drawn is what plays.
pub(crate) fn content_segments(
    trim: f32,
    window_len: f32,
    region: Option<LoopRegion>,
) -> Vec<ContentSegment> {
    let window_len = window_len.max(0.0);
    let Some(r) = region.filter(|r| r.applies_at(trim)) else {
        return vec![ContentSegment {
            offset: 0.0,
            content_start: trim,
            content_end: trim + window_len,
        }];
    };
    let mut out = vec![ContentSegment {
        offset: 0.0,
        content_start: trim,
        content_end: r.end.min(trim + window_len),
    }];
    // Offsets computed from the pass index, not accumulated, so a long
    // stretch doesn't drift off the grid.
    let first_wrap = r.end - trim;
    let mut pass = 0u32;
    loop {
        let offset = first_wrap + pass as f32 * r.period();
        if offset >= window_len {
            break;
        }
        out.push(ContentSegment {
            offset,
            content_start: r.start,
            content_end: r.end.min(r.start + (window_len - offset)),
        });
        pass += 1;
    }
    out
}

/// Where an instance's loop markers fall, in beats from its own start:
/// the loop start (only where the intro actually reaches it, so not on
/// the instance's left edge) and every wrap back to it (each one also
/// the loop end).
#[derive(Clone, PartialEq, Debug, Default)]
pub(crate) struct LoopMarkerOffsets {
    pub loop_start: Option<f32>,
    pub wraps: Vec<f32>,
}

pub(crate) fn loop_marker_offsets(
    trim: f32,
    window_len: f32,
    region: Option<LoopRegion>,
) -> LoopMarkerOffsets {
    let segments = content_segments(trim, window_len, region);
    let Some(r) = region.filter(|r| r.applies_at(trim)) else {
        return LoopMarkerOffsets::default();
    };
    let first = segments[0];
    let loop_start = (r.start > trim && r.start < first.content_end).then_some(r.start - trim);
    LoopMarkerOffsets {
        loop_start,
        wraps: segments[1..].iter().map(|s| s.offset).collect(),
    }
}

/// One note an instance plays, relative to the instance's own start.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct ExpandedNote {
    pub note: u8,
    pub offset: f32,
    pub length_beats: f32,
    pub velocity: u8,
    pub release_velocity: u8,
    /// The values at the note's start (a cut note: where it is cut).
    pub expressions: ExpressionValues,
    /// Tuning, Pressure and Brightness points from the note's own start (first
    /// at 0), empty where the note has no such curve.
    pub curves: [Vec<ExpressionPoint>; 3],
    /// The written note it plays: an index into the clip's `notes`.
    pub source: usize,
    /// Its [`content_segments`] index: 0 is the intro (or the only pass), then one per loop
    /// pass; a clip played alone adds the passes it has already played
    /// (`AloneWindow::first_pass`).
    pub pass: u32,
    /// Its arp step (`midi_performance`'s Arp), 0 for every other note; a grace note takes
    /// its note's. Each step draws its own Humanize values.
    pub step: u32,
    /// A note the performance panel added (a grace note, an arp step but a tone's first), not
    /// a written note playing: the
    /// piano roll draws it as a fill only. `expand_notes` sets it false.
    pub added: bool,
}

/// `n`'s curves for the part of it that plays: from `cut` beats into the note,
/// for `length` beats (`NoteExpression::cut`).
fn playing_curves(n: &MidiNote, cut: f32, length: f32) -> [Vec<ExpressionPoint>; 3] {
    NoteExpressionKind::CURVED.map(|kind| {
        let e = n.expressions.iter().find(|e| e.kind == kind);
        e.map_or_else(Vec::new, |e| e.cut(cut, length))
    })
}

/// Every note an instance plays: each [`content_segments`] stretch plays
/// the notes starting inside it. A note still sounding at the crop point
/// is cut short rather than dropped; one sounding across the loop start
/// is not replayed on each pass (only its onset would be heard, late).
pub(crate) fn expand_notes(
    notes: &[MidiNote],
    trim: f32,
    window_len: f32,
    region: Option<LoopRegion>,
) -> Vec<ExpandedNote> {
    let mut out = Vec::new();
    for (i, seg) in content_segments(trim, window_len, region)
        .iter()
        .enumerate()
    {
        for (source, n) in notes.iter().enumerate() {
            let end = n.start_beat + n.length_beats;
            let starts_inside = n.start_beat >= seg.content_start && n.start_beat < seg.content_end;
            let straddles_crop =
                i == 0 && n.start_beat < seg.content_start && end > seg.content_start;
            if !(starts_inside || straddles_crop) {
                continue;
            }
            let from = n.start_beat.max(seg.content_start);
            let length_beats = end.min(seg.content_end) - from;
            let curves = playing_curves(n, from - n.start_beat, length_beats);
            let mut expressions = ExpressionValues::of(n);
            expressions.tuning = curves[0].first().map(|p| p.value).or(expressions.tuning);
            expressions.pressure = curves[1].first().map(|p| p.value).or(expressions.pressure);
            expressions.brightness = curves[2]
                .first()
                .map(|p| p.value)
                .or(expressions.brightness);
            out.push(ExpandedNote {
                note: n.note,
                offset: seg.offset + (from - seg.content_start),
                length_beats,
                velocity: n.velocity,
                release_velocity: n.release_velocity,
                expressions,
                curves,
                source,
                pass: i as u32,
                step: 0,
                added: false,
            });
        }
    }
    out
}

/// Where a dragged loop-end marker lands: `raw` (already snapped) back at
/// or before the clip's start removes the loop (returns `0.0`); anywhere
/// else it stays at least [`MIN_LOOP_BEATS`] from the clip's start and
/// from `loop_start`.
pub(crate) fn constrain_loop_end(raw: f32, loop_start: f32) -> f32 {
    if raw <= 0.0 {
        return 0.0;
    }
    raw.max(loop_start.max(0.0) + MIN_LOOP_BEATS)
}

/// Where a dragged loop-start marker lands: between the clip's start and
/// [`MIN_LOOP_BEATS`] before `loop_end`.
pub(crate) fn constrain_loop_start(raw: f32, loop_end: f32) -> f32 {
    raw.clamp(0.0, (loop_end - MIN_LOOP_BEATS).max(0.0))
}

/// One undo entry: the notes and the selection. Restoring only the notes
/// left a stale selection after undoing a Paste.
#[derive(Clone)]
pub(crate) struct UndoSnapshot {
    pub(crate) notes: Vec<MidiNote>,
    pub(crate) selected: HashSet<u64>,
    /// `(loop_start, loop_end)` before the edit, or `None` for a note
    /// edit, which leaves the markers as they are. Sound for a linear
    /// history: a `None` entry's markers are still the current ones when
    /// it is undone, since every later marker edit is undone first. The
    /// current state pushed for redo always carries `Some`.
    pub(crate) loop_markers: Option<(f32, f32)>,
    /// The performance settings and the skip flag before the edit, `None` for an
    /// edit that leaves them as they are (sound for the same reason as `loop_markers`).
    pub(crate) performance: Option<(Performance, bool)>,
    /// The controller curves before the edit, `None` for an edit that leaves them (sound
    /// for the same reason as `loop_markers`).
    pub(crate) controllers: Option<Vec<ControllerCurve>>,
}

/// Every pitch class in sharps: the spelling crate's table.
pub(crate) const NOTE_NAMES: [&str; 12] = chords::SHARP_NAMES;

/// The key a note is spelt in: the computer keyboard's root (pitch class) and scale.
pub(crate) type NoteKey = (u8, crate::computer_keyboard::KeyboardScale);

/// Whether `pitch`'s pitch class belongs to `key`'s scale, in any octave.
pub(crate) fn pitch_in_key(pitch: u8, (root, scale): NoteKey) -> bool {
    scale.steps(root).contains(pitch)
}

/// Sharps only, whatever the key (the readouts spell by the key now).
#[cfg(test)]
pub(crate) fn note_name(note: u8) -> String {
    note_name_in_key(note, None)
}

/// The seven intervals a scale is spelt by: its own, its parent major/minor's for the
/// pentatonic and blues scales, none for whole tone.
fn spelling_intervals(scale: crate::computer_keyboard::KeyboardScale) -> Option<[u8; 7]> {
    use crate::computer_keyboard::KeyboardScale as S;
    let steps = match scale {
        S::MajorPentatonic | S::MajorBlues => S::Major,
        S::MinorPentatonic => S::NaturalMinor,
        S::WholeTone => return None,
        s => s,
    }
    .steps(0);
    let mut seven = [0u8; 7];
    if steps.len() != seven.len() {
        return None;
    }
    for (out, degree) in seven.iter_mut().zip(steps.degrees()) {
        *out = degree;
    }
    Some(seven)
}

/// The crate's spelling key for `key`, `None` for a scale with no key signature.
pub(crate) fn spelling_key((root, scale): NoteKey) -> Option<chords::SpellingKey> {
    spelling_intervals(scale).map(|i| chords::SpellingKey::new(root, i))
}

/// `note`'s name, spelt for `key` (flats in a flat key) or in sharps for
/// `None`, a note outside the key, and a scale with no key signature.
pub(crate) fn note_name_in_key(note: u8, key: Option<NoteKey>) -> String {
    chords::note_name(note, key.and_then(spelling_key))
}

/// `note_name_in_key` without the octave: "C#", "Db".
pub(crate) fn pitch_class_name_in_key(note: u8, key: Option<NoteKey>) -> String {
    let mut name = note_name_in_key(note, key);
    name.truncate(
        name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-')
            .len(),
    );
    name
}

/// The inverse of `note_name`: "D#3", "C-1", "G9". Case-insensitive, flats
/// ("Bb2") accepted as an input convenience; `None` for anything else or a
/// result outside 0..=127.
#[cfg(test)]
pub(crate) fn parse_note_name(text: &str) -> Option<u8> {
    let text = text.trim();
    let mut chars = text.chars();
    let base = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let (accidental, octave) = match rest.chars().next()? {
        '#' => (1, &rest[1..]),
        'b' => (-1, &rest[1..]),
        _ => (0, rest),
    };
    let digits = octave.strip_prefix('-').unwrap_or(octave);
    if digits.is_empty() || digits.len() > 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let octave: i32 = octave.parse().ok()?;
    let note = (octave + 1) * 12 + base + accidental;
    u8::try_from(note).ok().filter(|&n| n <= 127)
}

/// The `clap.note-name` entry covering `note`, if any; `key == -1`
/// means every key, and the first match wins (so a specific key should
/// be listed before a wildcard). Shared by the key-column labels and the
/// MIDI activity readout.
pub(crate) fn note_name_override(
    note: u8,
    overrides: &[crate::clap_host::ClapNoteNameEntry],
) -> Option<&str> {
    overrides
        .iter()
        .find(|e| e.key == note as i16 || e.key == -1)
        .map(|e| e.name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pitch_is_in_key_when_its_pitch_class_is_in_the_scale_in_any_octave() {
        use crate::computer_keyboard::KeyboardScale as S;
        let in_key =
            |key: NoteKey| -> Vec<u8> { (60..72).filter(|&p| pitch_in_key(p, key)).collect() };
        // C major: the white keys.
        assert_eq!(in_key((0, S::Major)), [60, 62, 64, 65, 67, 69, 71]);
        // D minor: D E F G A Bb C.
        assert_eq!(in_key((2, S::NaturalMinor)), [60, 62, 64, 65, 67, 69, 70]);
        // A minor pentatonic: A C D E G.
        assert_eq!(in_key((9, S::MinorPentatonic)), [60, 62, 64, 67, 69]);
        assert!(pitch_in_key(2, (2, S::NaturalMinor)) && pitch_in_key(122, (2, S::NaturalMinor)));
        assert!(!pitch_in_key(3, (2, S::NaturalMinor)) && !pitch_in_key(123, (2, S::NaturalMinor)));
    }

    fn key_of(clip: &MidiClip) -> u64 {
        use std::hash::Hasher;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        clip.expansion_key(crate::computer_keyboard::DEFAULT_KEY, &mut hasher);
        hasher.finish()
    }

    #[test]
    fn a_new_clips_performance_is_neutral_and_seeded_from_its_id() {
        let (a, b) = (MidiClip::new(1, "a".into()), MidiClip::new(2, "b".into()));
        assert!(a.performance.is_neutral());
        assert_ne!(a.performance.seed, b.performance.seed);
        assert_eq!(a.performance, Performance::new(1));
        assert!(!a.skips_midi_effects);
    }

    #[test]
    fn performance_is_neutral_with_the_master_switch_off_or_every_section_off() {
        let mut p = Performance::new(7);
        assert!(p.enabled, "a new clip's performance is on");
        p.velocity.offset = 20;
        assert!(!p.is_neutral(), "master on, Velocity moving");
        p.enabled = false;
        assert!(p.is_neutral(), "master switch off");
        p.enabled = true;
        p.velocity.offset = 0;
        assert!(p.is_neutral(), "every section off");
    }

    #[test]
    fn a_performance_change_moves_the_expansion_key() {
        let mut clip = MidiClip::new(1, "a".into());
        let before = key_of(&clip);
        clip.performance.velocity.range = 0.5;
        assert_ne!(key_of(&clip), before);
        let range_moved = key_of(&clip);
        clip.performance.seed ^= 1;
        assert_ne!(key_of(&clip), range_moved);
    }

    #[test]
    fn a_skip_flag_change_moves_the_expansion_key() {
        let mut clip = MidiClip::new(1, "a".into());
        let before = key_of(&clip);
        clip.skips_midi_effects = true;
        assert_ne!(key_of(&clip), before);
    }

    #[test]
    fn an_undo_snapshot_taken_before_a_settings_change_restores_the_settings() {
        use crate::edit_history::UndoStep;
        let mut clip = MidiClip::new(1, "a".into());
        let before = clip.history_entry();
        clip.history.push(before);
        clip.performance.velocity.offset = -30;
        clip.skips_midi_effects = true;
        let changed = (clip.performance.clone(), clip.skips_midi_effects);

        clip.step_history(UndoStep::Undo);
        assert_eq!(clip.performance, Performance::new(1));
        assert!(!clip.skips_midi_effects);
        clip.step_history(UndoStep::Redo);
        assert_eq!((clip.performance.clone(), clip.skips_midi_effects), changed);
    }

    #[test]
    fn a_note_edits_undo_snapshot_leaves_the_settings_alone() {
        use crate::edit_history::UndoStep;
        let mut clip = MidiClip::new(1, "a".into());
        clip.history.push(UndoSnapshot {
            notes: Vec::new(),
            selected: HashSet::new(),
            loop_markers: None,
            performance: None,
            controllers: None,
        });
        clip.performance.velocity.offset = 5;
        clip.step_history(UndoStep::Undo);
        assert_eq!(clip.performance.velocity.offset, 5);
    }

    #[test]
    fn snapshot_clone_carries_the_performance_and_the_skip_flag() {
        let mut clip = MidiClip::new(1, "a".into());
        clip.performance.vary_per_pass = true;
        clip.skips_midi_effects = true;
        let copy = clip.snapshot_clone();
        assert_eq!(copy.performance, clip.performance);
        assert!(copy.skips_midi_effects);
    }

    #[test]
    fn snapshot_clone_carries_the_pitch_view() {
        let mut clip = MidiClip::new(1, "a".into());
        assert_eq!(clip.pitch_view, PitchView::Piano);
        clip.pitch_view = PitchView::Scale;
        assert_eq!(clip.snapshot_clone().pitch_view, PitchView::Scale);
    }

    #[test]
    fn cc_names_cover_the_picker_list_and_label_uses_them() {
        assert_eq!(cc_name(11), Some("Expression"));
        assert_eq!(cc_name(74), Some("Cutoff (Brightness)"));
        assert_eq!(cc_name(3), None);
        // The picker lists Expression, the default a fresh CC lane starts from.
        assert!(NAMED_CCS.contains(&(11, "Expression")));
        assert_eq!(MidiAutomationTarget::Cc(11).label(), "CC 11 Expression");
        assert_eq!(MidiAutomationTarget::Cc(3).label(), "CC 3");
    }

    #[test]
    fn bank_select_data_entry_rpn_and_channel_mode_ccs_are_not_automatable() {
        for n in [0u8, 6, 32, 38]
            .into_iter()
            .chain(96..=101)
            .chain(120..=127)
        {
            assert!(!cc_is_automatable(n), "CC {n}");
        }
        for n in [11u8, 74, 102, 1, 64] {
            assert!(cc_is_automatable(n), "CC {n}");
        }
    }

    #[test]
    fn short_labels_fit_the_key_column() {
        assert_eq!(LowerLane::Velocity.short_label(), "Vel");
        assert_eq!(MidiAutomationTarget::PitchBend.short_label(), "Pitch");
        assert_eq!(MidiAutomationTarget::ModWheel.short_label(), "Mod");
        assert_eq!(MidiAutomationTarget::Cc(11).short_label(), "CC 11");
    }

    fn name_in(root: u8, scale: crate::computer_keyboard::KeyboardScale, pc: i32) -> String {
        let name = note_name_in_key(60 + pc as u8, Some((root, scale)));
        name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-')
            .to_string()
    }

    #[test]
    fn note_names_are_spelt_by_the_key() {
        use crate::computer_keyboard::KeyboardScale as S;
        assert_eq!(name_in(2, S::Major, 1), "C#");
        assert_eq!(name_in(1, S::Major, 1), "Db");
        assert_eq!(name_in(5, S::Major, 10), "Bb");
        assert_eq!(name_in(9, S::NaturalMinor, 8), "G#");
        assert_eq!(name_in(4, S::Major, 3), "D#");
        assert_eq!(name_in(0, S::Major, 1), "C#");
        assert_eq!(name_in(1, S::Major, 0), "C");
    }

    #[test]
    fn a_tie_between_sharp_and_flat_roots_takes_sharps() {
        use crate::computer_keyboard::KeyboardScale as S;
        assert_eq!(name_in(6, S::Major, 6), "F#");
        assert_eq!(name_in(6, S::Major, 5), "E#");
        assert_eq!(name_in(1, S::NaturalMinor, 1), "C#");
    }

    #[test]
    fn whole_tone_and_pentatonic_scales_spell_like_their_key() {
        use crate::computer_keyboard::KeyboardScale as S;
        assert_eq!(name_in(1, S::WholeTone, 1), "C#");
        assert_eq!(name_in(1, S::WholeTone, 3), "D#");
        assert_eq!(name_in(1, S::MajorPentatonic, 1), "Db");
        assert_eq!(name_in(5, S::MinorPentatonic, 10), "Bb");
        assert_eq!(name_in(5, S::MajorBlues, 10), "Bb");
    }

    #[test]
    fn each_keyboard_scale_feeds_the_spelling_crate_its_seven_intervals() {
        use crate::computer_keyboard::KeyboardScale as S;
        let own = |s: S| s.intervals().iter().map(|&i| i as u8).collect::<Vec<_>>();
        for scale in S::ALL {
            let seven = spelling_intervals(scale).map(Vec::from);
            let expected = match scale {
                S::MajorPentatonic | S::MajorBlues => Some(own(S::Major)),
                S::MinorPentatonic => Some(own(S::NaturalMinor)),
                S::WholeTone => None,
                s => Some(own(s)),
            };
            assert_eq!(seven, expected, "{scale:?}");
        }
        assert_eq!(spelling_key((3, S::WholeTone)), None);
        assert_eq!(
            spelling_key((1, S::MajorPentatonic)),
            Some(chords::SpellingKey::major(1))
        );
        assert_eq!(note_name_in_key(70, Some((5, S::MinorPentatonic))), "Bb4");
    }

    #[test]
    fn note_name_stays_in_sharps_and_the_octave_follows_the_letter() {
        use crate::computer_keyboard::KeyboardScale as S;
        assert_eq!(note_name(61), "C#4");
        assert_eq!(note_name_in_key(61, Some((1, S::Major))), "Db4");
        assert_eq!(note_name_in_key(60, Some((1, S::HarmonicMinor))), "B#3");
    }

    #[test]
    fn parse_note_name_reads_every_spelling_of_db_major_and_a_minor() {
        use crate::computer_keyboard::KeyboardScale as S;
        for key in [
            (1, S::Major),
            (9, S::NaturalMinor),
            (6, S::Major),
            (3, S::HarmonicMinor),
        ] {
            for n in 0..=127u8 {
                let name = note_name_in_key(n, Some(key));
                assert_eq!(parse_note_name(&name), Some(n), "{name} in {key:?}");
            }
        }
    }

    #[test]
    fn parse_note_name_round_trips_note_name_for_every_note() {
        for n in 0..=127u8 {
            assert_eq!(parse_note_name(&note_name(n)), Some(n), "{}", note_name(n));
        }
    }

    #[test]
    fn parse_note_name_accepts_case_flats_and_spaces_and_rejects_junk() {
        assert_eq!(parse_note_name("d#3"), Some(51));
        assert_eq!(parse_note_name(" C4 "), Some(60));
        assert_eq!(parse_note_name("Bb2"), Some(46));
        assert_eq!(parse_note_name("C-1"), Some(0));
        assert_eq!(parse_note_name("G9"), Some(127));
        for junk in [
            "", "C", "H3", "C#", "G#9", "C-2", "C 4", "C+4", "C##4", "4", "C4x", "60", "Cb-1",
            "C100", "é4",
        ] {
            assert_eq!(parse_note_name(junk), None, "{junk:?}");
        }
    }

    #[test]
    fn note_name_matches_established_app_conventions() {
        // Scientific pitch: middle C = 60 = "C4", the Sampler's default root.
        assert_eq!(note_name(60), "C4");
        assert_eq!(note_name(72), "C5");
        assert_eq!(note_name(63), "D#4");
        assert_eq!(note_name(0), "C-1");
    }

    fn entry(name: &str, key: i16) -> crate::clap_host::ClapNoteNameEntry {
        crate::clap_host::ClapNoteNameEntry {
            name: name.to_string(),
            key,
        }
    }

    #[test]
    fn a_pitch_class_name_drops_the_octave_and_keeps_the_key_spelling() {
        use crate::computer_keyboard::KeyboardScale as S;
        assert_eq!(pitch_class_name_in_key(61, None), "C#");
        assert_eq!(pitch_class_name_in_key(61, Some((1, S::Major))), "Db");
        assert_eq!(pitch_class_name_in_key(0, None), "C");
    }

    #[test]
    fn the_first_open_seeds_the_grid_no_coarser_than_a_quarter() {
        let seeded = |main: u32| {
            let mut clip = MidiClip::new(1, "c".to_string());
            clip.seed_grid_on_first_open(main);
            clip.grid_division
        };
        let got: Vec<u32> = [1, 2, 4, 8, 3, 6].into_iter().map(seeded).collect();
        assert_eq!(got, vec![4, 4, 4, 8, 6, 6]);
        let mut clip = MidiClip::new(1, "c".to_string());
        clip.seed_grid_on_first_open(8);
        clip.grid_division = 2;
        clip.seed_grid_on_first_open(4);
        assert_eq!(clip.grid_division, 2, "a reopened clip keeps its own grid");
    }

    #[test]
    fn note_name_override_matches_a_specific_key() {
        let overrides = vec![entry("Kick", 36), entry("Snare", 38)];
        assert_eq!(note_name_override(36, &overrides), Some("Kick"));
        assert_eq!(note_name_override(38, &overrides), Some("Snare"));
    }

    #[test]
    fn note_name_override_falls_back_to_none_with_no_match() {
        let overrides = vec![entry("Kick", 36)];
        assert_eq!(note_name_override(60, &overrides), None);
        assert_eq!(note_name_override(60, &[]), None);
    }

    #[test]
    fn note_name_override_key_minus_one_means_every_key() {
        let overrides = vec![entry("Anything", -1)];
        assert_eq!(note_name_override(0, &overrides), Some("Anything"));
        assert_eq!(note_name_override(127, &overrides), Some("Anything"));
    }

    #[test]
    fn note_name_override_first_match_in_order_wins() {
        // A specific key must be listed before a wildcard.
        let specific_first = vec![entry("Kick", 36), entry("Everything Else", -1)];
        assert_eq!(note_name_override(36, &specific_first), Some("Kick"));
        assert_eq!(
            note_name_override(50, &specific_first),
            Some("Everything Else")
        );

        let wildcard_first = vec![entry("Everything Else", -1), entry("Kick", 36)];
        assert_eq!(
            note_name_override(36, &wildcard_first),
            Some("Everything Else"),
            "the wildcard was listed first, so it wins even over an exact match later"
        );
    }
}

#[cfg(test)]
mod expression_tests {
    use super::*;

    fn curved() -> MidiNote {
        let points = [(0.0, 2.0), (0.4, -3.0), (0.7, 6.0)];
        plain().with_curve(NoteExpressionKind::Tuning, &points)
    }

    fn pairs(points: &[ExpressionPoint]) -> Vec<(f32, f32)> {
        points.iter().map(|p| (p.offset_beats, p.value)).collect()
    }

    #[test]
    fn a_cut_opens_with_the_value_in_force_and_keeps_the_points_inside() {
        let e = curved().expressions.remove(0);
        type Case = (f32, f32, &'static [(f32, f32)]);
        let cases: [Case; 5] = [
            // from before: the curve stays where it was, its first value before it
            (-0.25, 1.25, &[(0.0, 2.0), (0.65, -3.0), (0.95, 6.0)]),
            (0.1, 0.5, &[(0.0, 2.0), (0.3, -3.0)]),
            (0.4, 0.6, &[(0.0, -3.0), (0.3, 6.0)]),
            (1.5, 0.5, &[(0.0, 6.0)]),
            (0.0, 0.4, &[(0.0, 2.0)]),
        ];
        for (from, length, want) in cases {
            let got = pairs(&e.cut(from, length));
            assert_eq!(got.len(), want.len(), "{from} {length}: {got:?}");
            for (g, w) in got.iter().zip(want) {
                assert!(
                    (g.0 - w.0).abs() < 1e-6 && g.1 == w.1,
                    "{from} {length}: {got:?}"
                );
            }
        }
    }

    #[test]
    fn glued_curves_follow_at_their_own_place_and_a_missing_one_is_neutral() {
        let mut second = plain();
        second.start_beat = 1.0;
        let mut joined = curved();
        joined.join_curves(&second);
        let want = [(0.0, 2.0), (0.4, -3.0), (0.7, 6.0), (1.0, 0.0)];
        assert_eq!(pairs(&joined.expressions[0].points), want);
        // With no curve on either, the first note's value stays.
        second.set_expression(NoteExpressionKind::Tuning, 3.0);
        let mut first = plain();
        first.join_curves(&second);
        assert!(first.expressions.is_empty());
        // Two long curves still fit what the engine publishes.
        let long: Vec<(f32, f32)> = (0..400)
            .map(|i| (i as f32 / 400.0, (i % 2) as f32))
            .collect();
        let mut first = plain().with_curve(NoteExpressionKind::Pressure, &long);
        let mut second = first.clone();
        second.start_beat = 1.0;
        first.join_curves(&second);
        assert!(first.expressions[0].points.len() <= MAX_EXPRESSION_POINTS);
    }

    fn plain() -> MidiNote {
        MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        }
    }

    #[test]
    fn a_new_note_has_no_expressions_and_the_default_release_velocity() {
        let n = plain();
        assert_eq!(n.release_velocity, 64);
        for kind in NoteExpressionKind::ALL {
            assert!(!n.has_expression(kind));
            assert_eq!(n.expression(kind), kind.default_value());
        }
    }

    #[test]
    fn setting_an_expression_stores_one_point_at_the_notes_start() {
        let mut n = plain();
        n.set_expression(NoteExpressionKind::Pan, -0.5);
        assert_eq!(n.expression(NoteExpressionKind::Pan), -0.5);
        assert_eq!(
            n.expressions,
            vec![NoteExpression {
                kind: NoteExpressionKind::Pan,
                points: vec![ExpressionPoint {
                    offset_beats: 0.0,
                    value: -0.5
                }],
            }]
        );
        n.set_expression(NoteExpressionKind::Pan, 0.25);
        assert_eq!(n.expressions.len(), 1, "the same kind is replaced");
        assert_eq!(n.expression(NoteExpressionKind::Pan), 0.25);
    }

    #[test]
    fn setting_an_expression_to_its_default_removes_the_entry() {
        let mut n = plain();
        n.set_expression(NoteExpressionKind::Tuning, 2.0);
        n.set_expression(NoteExpressionKind::Pressure, 0.5);
        n.set_expression(NoteExpressionKind::Tuning, 0.0);
        assert!(!n.has_expression(NoteExpressionKind::Tuning));
        assert!(n.has_expression(NoteExpressionKind::Pressure));
        assert_eq!(n.expressions.len(), 1);
    }

    #[test]
    fn each_kind_has_its_neutral_value_and_range() {
        use NoteExpressionKind as K;
        let table = [
            (K::Pan, 0.0, (-1.0, 1.0)),
            (K::Tuning, 0.0, (-48.0, 48.0)),
            (K::Pressure, 0.0, (0.0, 1.0)),
            (K::Brightness, 0.5, (0.0, 1.0)),
        ];
        for (kind, neutral, range) in table {
            assert_eq!(kind.default_value(), neutral, "{kind:?}");
            assert_eq!(kind.range(), range, "{kind:?}");
            assert_eq!(K::from_name(kind.name()), Some(kind));
        }
    }

    #[test]
    fn a_note_at_brightness_one_half_stores_no_entry() {
        let mut n = plain();
        n.set_expression(NoteExpressionKind::Brightness, 0.8);
        assert!(n.has_expression(NoteExpressionKind::Brightness));
        n.set_expression(NoteExpressionKind::Brightness, 0.5);
        assert!(n.expressions.is_empty());
        assert_eq!(n.expression(NoteExpressionKind::Brightness), 0.5);
    }

    #[test]
    fn cc74_and_brightness_map_both_ways_with_64_at_the_centre() {
        assert_eq!(brightness_from_cc74(64), 0.5);
        assert_eq!(brightness_from_cc74(0), 0.0);
        assert_eq!(brightness_from_cc74(127), 1.0);
        for v in 0..=127u8 {
            assert_eq!(cc74_from_brightness(brightness_from_cc74(v)), v);
        }
    }

    #[test]
    fn expression_values_clamp_to_the_kinds_range() {
        let mut n = plain();
        n.set_expression(NoteExpressionKind::Pan, 5.0);
        n.set_expression(NoteExpressionKind::Tuning, -40.0);
        n.set_expression(NoteExpressionKind::Pressure, -1.0);
        assert_eq!(n.expression(NoteExpressionKind::Pan), 1.0);
        assert_eq!(n.expression(NoteExpressionKind::Tuning), -40.0);
        n.set_expression(NoteExpressionKind::Tuning, -90.0);
        assert_eq!(n.expression(NoteExpressionKind::Tuning), -48.0);
        assert!(
            !n.has_expression(NoteExpressionKind::Pressure),
            "clamped to the default"
        );
        n.set_expression(NoteExpressionKind::Pan, f32::NAN);
        assert!(
            !n.has_expression(NoteExpressionKind::Pan),
            "NaN is the default"
        );
    }

    #[test]
    fn a_cloned_note_carries_its_expressions_and_release_velocity() {
        let mut n = plain();
        n.set_expression(NoteExpressionKind::Pressure, 0.7);
        n.release_velocity = 10;
        let copy = n.clone();
        assert_eq!(copy, n);
        assert_eq!(copy.expression(NoteExpressionKind::Pressure), 0.7);
    }

    #[test]
    fn expanded_notes_carry_the_expressions_as_plain_values() {
        let mut n = plain();
        n.set_expression(NoteExpressionKind::Tuning, 2.0);
        n.release_velocity = 20;
        let out = expand_notes(&[n], 0.0, 4.0, None);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].release_velocity, 20);
        assert_eq!(out[0].expressions.tuning, Some(2.0));
        assert_eq!(out[0].expressions.pan, None);
    }
}

#[cfg(test)]
mod loop_tests {
    use super::*;

    fn region(start: f32, end: f32) -> Option<LoopRegion> {
        LoopRegion::new(start, end)
    }

    fn note(id: u64, pitch: u8, start: f32, len: f32) -> MidiNote {
        MidiNote {
            id,
            note: pitch,
            start_beat: start,
            length_beats: len,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        }
    }

    /// (pitch, offset) of every expanded note, for compact asserts.
    fn onsets(notes: &[ExpandedNote]) -> Vec<(u8, f32)> {
        notes.iter().map(|n| (n.note, n.offset)).collect()
    }

    /// A start at an end so far out that `end - MIN_PERIOD` rounds back
    /// to `end` (a crafted file) gave a zero period, which
    /// `content_segments` tiled forever; it, and an infinite end, is no
    /// loop.
    #[test]
    fn an_unrepresentably_short_loop_is_no_loop() {
        let far = 2f32.powi(20);
        assert_eq!(region(far, far), None);
        assert_eq!(region(0.0, f32::INFINITY), None);
        assert!(region(0.0, far).is_some());
        assert!(
            region(1024.0, 1024.0).is_some(),
            "pulled back, still a loop"
        );
    }

    #[test]
    fn no_end_marker_means_no_loop() {
        assert_eq!(region(4.0, 0.0), None);
        assert_eq!(content_beat_at(2.0, None, 30.0), 32.0);
        assert_eq!(
            content_segments(2.0, 30.0, None),
            vec![ContentSegment {
                offset: 0.0,
                content_start: 2.0,
                content_end: 32.0
            }]
        );
    }

    #[test]
    fn only_an_end_marker_repeats_the_clip_from_its_start() {
        // loopStart 0 is the old single-loop-point behaviour: x mod end.
        let r = region(0.0, 8.0);
        for trim in [0.0f32, 3.0] {
            for i in 0..64 {
                let offset = i as f32 * 0.75;
                assert_eq!(
                    content_beat_at(trim, r, offset),
                    (trim + offset).rem_euclid(8.0),
                    "trim {trim}, offset {offset}"
                );
            }
        }
    }

    #[test]
    fn the_intro_plays_once_then_the_loop_repeats() {
        // Intro [0, 4), loop [4, 8), and a tail at 8 that is never reached.
        let notes = vec![
            note(1, 60, 0.0, 1.0),
            note(2, 64, 4.0, 1.0),
            note(3, 67, 8.0, 1.0),
        ];
        let r = region(4.0, 8.0);
        assert_eq!(content_beat_at(0.0, r, 2.0), 2.0);
        assert_eq!(content_beat_at(0.0, r, 8.0), 4.0, "wraps to the loop start");
        assert_eq!(content_beat_at(0.0, r, 13.0), 5.0);
        let out = expand_notes(&notes, 0.0, 20.0, r);
        assert_eq!(
            onsets(&out),
            vec![(60, 0.0), (64, 4.0), (64, 8.0), (64, 12.0), (64, 16.0)],
            "intro once, the loop every 4 beats, the tail never"
        );
    }

    #[test]
    fn each_expanded_note_names_its_written_note_and_its_pass() {
        // Intro [0, 4) then the loop [4, 8): the intro pass plays both, two loop passes follow.
        let notes = vec![note(1, 60, 0.0, 1.0), note(2, 64, 5.0, 1.0)];
        let out = expand_notes(&notes, 0.0, 16.0, region(4.0, 8.0));
        let tags: Vec<(usize, u32)> = out.iter().map(|n| (n.source, n.pass)).collect();
        assert_eq!(tags, vec![(0, 0), (1, 0), (1, 1), (1, 2)]);
    }

    #[test]
    fn segments_follow_the_window_and_stop_at_its_end() {
        let seg = |offset, content_start, content_end| ContentSegment {
            offset,
            content_start,
            content_end,
        };
        assert_eq!(
            content_segments(0.0, 14.0, region(4.0, 8.0)),
            vec![seg(0.0, 0.0, 8.0), seg(8.0, 4.0, 8.0), seg(12.0, 4.0, 6.0)]
        );
        // A window shorter than the intro never reaches the loop.
        assert_eq!(content_segments(0.0, 6.0, region(4.0, 8.0)).len(), 1);
    }

    #[test]
    fn a_crop_before_the_loop_shortens_the_intro_only() {
        let notes = vec![
            note(1, 60, 0.0, 1.0),
            note(2, 62, 2.0, 1.0),
            note(3, 64, 4.0, 1.0),
        ];
        let out = expand_notes(&notes, 1.0, 11.0, region(4.0, 8.0));
        // Content 1..8 once (62 at offset 1, 64 at 3), then 4..8 from 7.
        assert_eq!(onsets(&out), vec![(62, 1.0), (64, 3.0), (64, 7.0)]);
    }

    #[test]
    fn a_crop_inside_the_loop_starts_mid_loop_then_loops_the_whole_region() {
        // Ableton's start marker inside the loop: play from it to the
        // loop end, then loop start..end.
        let notes = vec![note(1, 64, 4.0, 1.0), note(2, 65, 6.0, 1.0)];
        let r = region(4.0, 8.0);
        assert_eq!(content_beat_at(5.0, r, 0.0), 5.0);
        assert_eq!(content_beat_at(5.0, r, 3.0), 4.0, "wraps after 3 beats");
        let out = expand_notes(&notes, 5.0, 11.0, r);
        assert_eq!(
            onsets(&out),
            vec![(65, 1.0), (64, 3.0), (65, 5.0), (64, 7.0), (65, 9.0)]
        );
    }

    #[test]
    fn a_crop_past_the_loop_end_plays_the_content_after_it() {
        let notes = vec![note(1, 64, 4.0, 1.0), note(2, 67, 9.0, 1.0)];
        let r = region(4.0, 8.0);
        assert_eq!(
            content_beat_at(8.0, r, 5.0),
            13.0,
            "no wrap: the loop is cropped away"
        );
        let out = expand_notes(&notes, 8.0, 16.0, r);
        assert_eq!(onsets(&out), vec![(67, 1.0)]);
        assert_eq!(
            loop_marker_offsets(8.0, 16.0, r),
            LoopMarkerOffsets::default()
        );
    }

    #[test]
    fn a_note_sounding_at_the_crop_is_cut_short_but_not_replayed_over_the_loop_start() {
        // A long note from beat 3 sounds across both the crop (3.5) and
        // the loop start (4).
        let notes = vec![note(1, 60, 3.0, 2.0)];
        let out = expand_notes(&notes, 3.5, 12.0, region(4.0, 8.0));
        assert_eq!(out.len(), 1, "only the cut-short first sounding: {out:?}");
        assert_eq!(out[0].offset, 0.0);
        assert_eq!(out[0].length_beats, 1.5);
    }

    #[test]
    fn a_note_crossing_the_right_trim_is_cut_at_it() {
        let notes = vec![note(1, 60, 2.0, 4.0)];
        let out = expand_notes(&notes, 0.0, 3.0, None);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].offset, 2.0);
        assert_eq!(out[0].length_beats, 1.0, "stops at the window end");
    }

    #[test]
    fn a_note_crossing_a_loop_segments_end_is_cut_each_pass_and_still_starts_on_the_next() {
        // Loop [4, 8): a note at 7 runs 3 beats, past the loop end.
        let notes = vec![note(1, 64, 7.0, 3.0)];
        let out = expand_notes(&notes, 4.0, 12.0, region(4.0, 8.0));
        let cut: Vec<(f32, f32)> = out.iter().map(|n| (n.offset, n.length_beats)).collect();
        assert_eq!(cut, vec![(3.0, 1.0), (7.0, 1.0), (11.0, 1.0)]);
    }

    fn tuning(n: &ExpandedNote) -> Vec<(f32, f32)> {
        n.curves[0]
            .iter()
            .map(|p| (p.offset_beats, p.value))
            .collect()
    }

    #[test]
    fn a_note_cut_at_the_crop_point_shifts_its_points_and_starts_at_the_value_there() {
        // Slide 0 -> 1 -> 2 -> 3 at 0, 1, 2, 3 beats; cropped at beat 2.5.
        let points = [(0.0, 0.0), (1.0, 1.0), (2.0, 2.0), (3.0, 3.0)];
        let notes = vec![note(1, 60, 0.0, 4.0).with_curve(NoteExpressionKind::Tuning, &points)];
        let out = expand_notes(&notes, 2.5, 4.0, None);
        assert_eq!(tuning(&out[0]), vec![(0.0, 2.0), (0.5, 3.0)]);
        assert_eq!(out[0].expressions.tuning, Some(2.0));
    }

    #[test]
    fn points_past_the_loop_end_are_dropped_and_each_pass_replays_the_curve() {
        // Loop [4, 8): a 3-beat note at 7 is cut to 1 beat; its point at 2 is gone.
        let points = [(0.0, 1.0), (0.5, 2.0), (2.0, 3.0)];
        let notes = vec![note(1, 64, 7.0, 3.0).with_curve(NoteExpressionKind::Tuning, &points)];
        let out = expand_notes(&notes, 4.0, 12.0, region(4.0, 8.0));
        assert_eq!(out.len(), 3);
        for n in &out {
            assert_eq!(tuning(n), vec![(0.0, 1.0), (0.5, 2.0)]);
        }
    }

    #[test]
    fn a_note_without_a_curve_expands_to_none() {
        let out = expand_notes(&[note(1, 60, 0.0, 1.0)], 0.0, 2.0, None);
        assert!(out[0].curves.iter().all(|c| c.is_empty()));
        assert_eq!(out[0].expressions, ExpressionValues::default());
    }

    #[test]
    fn markers_sit_on_the_same_song_beats_however_far_the_clip_is_cropped() {
        // An instance at song beat 16 cropped left by `c` starts at
        // 16 + c with trim c; its markers' song beats must not move.
        let r = region(4.0, 8.0);
        let uncropped = loop_marker_offsets(0.0, 24.0, r);
        assert_eq!(uncropped.loop_start, Some(4.0));
        assert_eq!(uncropped.wraps, vec![8.0, 12.0, 16.0, 20.0]);
        for c in [0.5f32, 1.0, 3.0, 4.0, 5.0, 7.75] {
            let cropped = loop_marker_offsets(c, 24.0 - c, r);
            let song = |o: f32| 16.0 + c + o;
            let expected_start = (c < 4.0).then_some(20.0);
            assert_eq!(cropped.loop_start.map(song), expected_start, "crop {c}");
            let wraps: Vec<f32> = cropped.wraps.iter().map(|&o| song(o)).collect();
            assert_eq!(wraps, vec![24.0, 28.0, 32.0, 36.0], "crop {c}");
        }
    }

    #[test]
    fn a_loop_start_at_the_clip_start_draws_no_start_marker() {
        let m = loop_marker_offsets(0.0, 20.0, region(0.0, 8.0));
        assert_eq!(
            m.loop_start, None,
            "it would sit on the clip's own left edge"
        );
        assert_eq!(m.wraps, vec![8.0, 16.0]);
    }

    #[test]
    fn a_note_on_the_loop_start_plays_on_every_drawn_wrap() {
        let notes = vec![note(1, 64, 4.0, 0.5)];
        let r = region(4.0, 8.0);
        for trim in [0.0f32, 2.0, 5.0, 6.5] {
            let wraps = loop_marker_offsets(trim, 30.0, r).wraps;
            let played: Vec<f32> = expand_notes(&notes, trim, 30.0, r)
                .iter()
                .map(|n| n.offset)
                .collect();
            let replays = &played[played.len() - wraps.len()..];
            assert_eq!(replays, wraps.as_slice(), "trim {trim}");
        }
    }

    #[test]
    fn the_shortest_loop_is_one_beat() {
        // loopStart stays at least a beat before loopEnd.
        assert_eq!(constrain_loop_start(7.5, 8.0), 7.0);
        assert_eq!(constrain_loop_start(-2.0, 8.0), 0.0);
        assert_eq!(constrain_loop_start(2.0, 8.0), 2.0);
        assert_eq!(
            constrain_loop_start(0.5, 1.0),
            0.0,
            "a 1-beat loop pins the start"
        );
        // loopEnd stays a beat past the start and the clip's start.
        assert_eq!(constrain_loop_end(0.25, 0.0), 1.0);
        assert_eq!(constrain_loop_end(2.5, 2.0), 3.0);
        assert_eq!(constrain_loop_end(3.0, 2.0), 3.0);
        assert_eq!(constrain_loop_end(12.0, 2.0), 12.0);
        // Dragged back to the margin, the loop goes away.
        assert_eq!(constrain_loop_end(0.0, 2.0), 0.0);
    }

    #[test]
    fn a_degenerate_loop_from_a_file_is_bounded() {
        let r = region(5.0, 5.0).unwrap();
        assert!(r.start < r.end);
        let segs = content_segments(0.0, 64.0, Some(r));
        assert!(segs.len() <= 64 * 64 + 2, "bounded: {}", segs.len());
    }
}
