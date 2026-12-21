//! A MIDI take: what one track's recorder collects between its first
//! note-on and the Stop or punch-out that ends it, and the pure rules
//! around it (when a take starts, its bar bounds, which clip lane a
//! controller feeds, its name). The glue that drives takes from the
//! captured events is `app_midi_record.rs`.

use crate::live_events::{CapturedEvent, LiveEvent};
use crate::midi_clip::{
    ExpressionPoint, MidiAutomationTarget, MidiNote, NoteExpression, NoteExpressionKind,
};
use std::collections::HashMap;

/// Whether a note-on on a lane starts a take: the transport plays, the
/// Record button is on and the lane is a live-input target.
pub(crate) fn wants_midi_take(record_on: bool, playing: bool, is_target: bool) -> bool {
    playing && record_on && is_target
}

/// The clip bounds of a take that never wrapped: the bar of its first
/// event to the bar after the stop (at least one bar).
pub(crate) fn take_bounds(first_event_beat: f64, stop_beat: f64, beats_per_bar: f32) -> (f32, f32) {
    let bar = f64::from(beats_per_bar.max(0.25));
    let start = (first_event_beat / bar).floor() * bar;
    let end = ((stop_beat / bar).ceil() * bar).max(start + bar);
    (start as f32, end as f32)
}

/// The clip bounds of a take that wrapped at the loop range: the range
/// rounded outwards to whole bars.
pub(crate) fn overdub_bounds(range_start: f32, range_end: f32, beats_per_bar: f32) -> (f32, f32) {
    let bar = beats_per_bar.max(0.25);
    let start = (range_start / bar).floor() * bar;
    let end = ((range_end / bar).ceil() * bar).max(start + bar);
    (start, end)
}

/// The clip lane a controller event feeds; `None` for notes. CC 1 is the
/// mod wheel's own lane, never `Cc(1)`.
pub(crate) fn lane_target_for(event: &LiveEvent) -> Option<MidiAutomationTarget> {
    match event {
        LiveEvent::PitchBend(_) => Some(MidiAutomationTarget::PitchBend),
        LiveEvent::ControlChange { cc: 1, .. } => Some(MidiAutomationTarget::ModWheel),
        LiveEvent::ControlChange { cc, .. } => Some(MidiAutomationTarget::Cc(*cc)),
        LiveEvent::NoteOn { .. }
        | LiveEvent::NoteOff { .. }
        | LiveEvent::NoteOffVelocity { .. }
        | LiveEvent::NoteExpression { .. } => None,
    }
}

/// A controller event's value as the 0..100 percent an automation curve
/// speaks in; 0 for a note.
pub(crate) fn controller_percent(event: &LiveEvent) -> f32 {
    match event {
        LiveEvent::ControlChange { value, .. } => 100.0 * f32::from(*value) / 127.0,
        LiveEvent::PitchBend(value) => 100.0 * f32::from(*value) / 16383.0,
        LiveEvent::NoteOn { .. }
        | LiveEvent::NoteOff { .. }
        | LiveEvent::NoteOffVelocity { .. }
        | LiveEvent::NoteExpression { .. } => 0.0,
    }
}

/// "<Track> take N", N one more than the highest number the library clips already named
/// "<Track> take N" carry, so a deleted middle take's number is not given twice
/// (`names::next_number_after`).
pub(crate) fn take_name<'a>(track_name: &str, existing: impl Iterator<Item = &'a str>) -> String {
    let prefix = format!("{track_name} take ");
    format!(
        "{prefix}{}",
        crate::names::next_number_after(existing, &prefix)
    )
}

/// One track's running take. Notes are relative to `start_bar_beat` (the
/// bar of the first event); a wrap at the loop range keeps appending to the
/// same lists.
pub(crate) struct MidiTake {
    /// The track whose lane receives the clip (a Group's id for a Group).
    pub lane: u64,
    /// The track's name for the status line, refreshed every frame.
    pub track_name: String,
    pub first_event_beat: f64,
    pub start_bar_beat: f32,
    pub notes: Vec<MidiNote>,
    /// Notes not yet released, by (channel, note), as an index into `notes`.
    open: HashMap<(u8, u8), usize>,
    /// Controller samples `(song beat, percent)` per clip lane, in arrival
    /// order.
    pub controllers: Vec<(MidiAutomationTarget, Vec<(f64, f32)>)>,
    /// Set by the first wrap at the loop range; `range` is then that
    /// range, and the clip takes its bounds.
    pub wrapped: bool,
    pub range: Option<(f32, f32)>,
    /// The latest song beat seen, from an event or the playhead: where
    /// notes still held at Stop end.
    pub last_beat: f64,
    last_event_beat: f64,
}

/// A wrap is a jump back by more than this many beats between two events.
const WRAP_JUMP_BEATS: f64 = 1.0;

impl MidiTake {
    /// A take starting at `first_event_beat`; `held` are the keys already
    /// down (channel, note, velocity), recorded from the clip's first beat.
    pub fn start(
        lane: u64,
        first_event_beat: f64,
        start_bar_beat: f32,
        held: impl Iterator<Item = (u8, u8, u8)>,
    ) -> Self {
        let mut take = Self {
            lane,
            track_name: String::new(),
            first_event_beat,
            start_bar_beat,
            notes: Vec::new(),
            open: HashMap::new(),
            controllers: Vec::new(),
            wrapped: false,
            range: None,
            last_beat: first_event_beat,
            last_event_beat: first_event_beat,
        };
        for (channel, note, velocity) in held {
            take.open_note(channel, note, velocity, 0.0);
        }
        take
    }

    fn open_note(&mut self, channel: u8, note: u8, velocity: u8, start: f32) {
        // A second note-on for a held key ends the first where it starts.
        self.close_note(channel, note, start);
        self.open.insert((channel, note), self.notes.len());
        self.notes.push(MidiNote {
            id: self.notes.len() as u64 + 1,
            note,
            start_beat: start,
            length_beats: 0.0,
            velocity,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
    }

    fn close_note(&mut self, channel: u8, note: u8, end: f32) {
        if let Some(idx) = self.open.remove(&(channel, note)) {
            let n = &mut self.notes[idx];
            n.length_beats = (end - n.start_beat).max(0.0);
            let length = n.length_beats;
            for e in &mut n.expressions {
                e.points.retain(|p| p.offset_beats <= length);
                e.thin(e.kind.thin_tolerance());
            }
            // A curve that ended up flat at neutral says nothing.
            n.expressions
                .retain(|e| e.points.iter().any(|p| p.value != e.kind.default_value()));
        }
    }

    /// Appends one value to the open note's curve of `kind`. A curve's
    /// first point is always at offset 0: one arriving later is preceded by
    /// the neutral the note started from.
    fn add_expression(
        &mut self,
        channel: u8,
        note: u8,
        kind: NoteExpressionKind,
        value: f32,
        relative: f32,
    ) {
        let Some(&idx) = self.open.get(&(channel, note)) else {
            return;
        };
        let n = &mut self.notes[idx];
        let offset = (relative - n.start_beat).max(0.0);
        let (lo, hi) = kind.range();
        let value = if value.is_nan() {
            kind.default_value()
        } else {
            value.clamp(lo, hi)
        };
        let at = |offset_beats, value| ExpressionPoint {
            offset_beats,
            value,
        };
        let curve = match n.expressions.iter().position(|e| e.kind == kind) {
            Some(i) => &mut n.expressions[i],
            None => {
                n.expressions.push(NoteExpression {
                    kind,
                    points: Vec::new(),
                });
                n.expressions.last_mut().expect("just pushed")
            }
        };
        if curve.points.is_empty() {
            if offset > 0.0 {
                curve.points.push(at(0.0, kind.default_value()));
            }
            curve.points.push(at(offset, value));
        } else {
            curve.points.push(at(offset, value));
        }
    }

    /// Takes one captured event. `loop_range` is the active loop range, if
    /// any: a jump back in time inside it is a wrap.
    pub fn apply(&mut self, captured: &CapturedEvent, loop_range: Option<(f32, f32)>) {
        let beat = captured.song_beat;
        if let Some(range) = loop_range {
            if beat < self.last_event_beat - WRAP_JUMP_BEATS {
                self.wrap(range);
            }
        }
        self.last_event_beat = beat;
        self.note_playhead(beat);
        let relative = (beat - f64::from(self.start_bar_beat)) as f32;
        match captured.event {
            LiveEvent::NoteOn { note, velocity, .. } => {
                self.open_note(captured.channel, note, velocity, relative);
            }
            LiveEvent::NoteOff { note, .. } => {
                // A release before its press, in a loop: the turn went unnoticed (a loop of one
                // beat or less jumps back by no more than `WRAP_JUMP_BEATS`), so the note runs
                // to the loop end. Such passes are not told apart (accepted, Bram 2026-12-22).
                let pressed = self
                    .open
                    .get(&(captured.channel, note))
                    .map(|&i| self.notes[i].start_beat);
                let end = match (pressed, loop_range) {
                    (Some(start), Some((_, loop_end))) if relative < start => {
                        loop_end - self.start_bar_beat
                    }
                    _ => relative,
                };
                self.close_note(captured.channel, note, end);
            }
            LiveEvent::NoteExpression {
                note, kind, value, ..
            } => self.add_expression(captured.channel, note, kind, value, relative),
            ref controller => {
                if let Some(target) = lane_target_for(controller) {
                    let sample = (beat, controller_percent(controller));
                    match self.controllers.iter_mut().find(|(t, _)| *t == target) {
                        Some((_, samples)) => samples.push(sample),
                        None => self.controllers.push((target, vec![sample])),
                    }
                }
            }
        }
    }

    /// The stop beat so far. After a wrap it is the current pass's, so a
    /// note held at Stop does not run on into the previous pass.
    pub fn note_playhead(&mut self, beat: f64) {
        self.last_beat = if self.wrapped {
            beat
        } else {
            self.last_beat.max(beat)
        };
    }

    /// Ends every note still held at `end` (relative to `start_bar_beat`).
    pub fn close_open_notes(&mut self, end: f32) {
        let held: Vec<(u8, u8)> = self.open.keys().copied().collect();
        for (channel, note) in held {
            self.close_note(channel, note, end);
        }
    }

    /// The notes that have ended, for the pseudo clip the audio thread plays.
    pub fn closed_notes(&self) -> impl Iterator<Item = &MidiNote> {
        let open: std::collections::HashSet<usize> = self.open.values().copied().collect();
        self.notes
            .iter()
            .enumerate()
            .filter(move |(i, _)| !open.contains(i))
            .map(|(_, n)| n)
    }

    /// The playhead jumped back to the loop start: the clip takes the
    /// range's bounds from here and every held note ends at the range end,
    /// not restarted.
    pub fn wrap(&mut self, range: (f32, f32)) {
        if !self.wrapped {
            self.wrapped = true;
            self.range = Some(range);
        }
        self.close_open_notes(range.1 - self.start_bar_beat);
    }

    /// The loop range the take wrapped at, `None` before its first wrap.
    pub fn wrapped_range(&self) -> Option<(f32, f32)> {
        self.range.filter(|_| self.wrapped)
    }

    /// The clip's `(start, end)` in song beats, given the stop beat.
    pub fn bounds(&self, stop_beat: f64, beats_per_bar: f32) -> (f32, f32) {
        match self.wrapped_range() {
            Some((start, end)) => overdub_bounds(start, end, beats_per_bar),
            None => take_bounds(self.first_event_beat, stop_beat, beats_per_bar),
        }
    }
}

/// Grid assist's record quantize (the Play helpers' Strength): where a recorded note is kept.
/// It is applied where a take's notes are read (the running take heard in the next pass, the
/// clips made on Stop), never where they are stored, so the take as played stays one Undo away.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RecordQuantize {
    /// The Top menu's grid, in steps per quarter.
    pub division: u32,
    pub meter: crate::time_signature::TimeSignature,
    /// How far a note moves towards its target, `0.0..=1.0`.
    pub strength: f64,
}

impl RecordQuantize {
    /// The start of a note that starts `start` beats into content placed at song beat
    /// `origin`, moved towards its grid target (`grid_assist::recorded_shift`, judged on the
    /// song beat as written). Callers move only the start: the length stands and expression
    /// points, offsets from the start, go with it.
    ///
    /// `range` is the loop range the take wrapped at. A note played inside it that the move
    /// takes out of it lands where the loop plays that moment, as the playhead wraps: a target
    /// on the range end is the range start (the live hold sounds it there too), one before
    /// the range start is that far before its end.
    pub fn start(&self, start: f32, origin: f32, range: Option<(f32, f32)>) -> f32 {
        let played = f64::from(origin) + f64::from(start);
        let mut shift =
            crate::grid_assist::recorded_shift(played, self.division, self.meter, self.strength);
        if let Some((from, to)) = range.map(|(s, e)| (f64::from(s), f64::from(e))) {
            let kept = played + shift;
            if to > from && (from..to).contains(&played) && !(from..to).contains(&kept) {
                shift = from + (kept - from).rem_euclid(to - from) - played;
            }
        }
        if shift == 0.0 {
            start
        } else {
            start + shift as f32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wants_midi_take_requires_record_and_target() {
        assert!(wants_midi_take(true, true, true));
        assert!(!wants_midi_take(false, true, true), "record off");
        assert!(!wants_midi_take(true, false, true), "stopped");
        assert!(!wants_midi_take(true, true, false), "not a target");
    }

    #[test]
    fn bounds_round_to_bar() {
        assert_eq!(take_bounds(5.3, 9.0, 4.0), (4.0, 12.0));
        assert_eq!(take_bounds(4.0, 8.0, 4.0), (4.0, 8.0));
        assert_eq!(take_bounds(4.5, 4.6, 4.0), (4.0, 8.0), "at least one bar");
        assert_eq!(take_bounds(7.0, 20.0, 3.0), (6.0, 21.0));
    }

    #[test]
    fn overdub_bounds_cover_the_range() {
        assert_eq!(overdub_bounds(6.0, 14.0, 4.0), (4.0, 16.0));
        assert_eq!(overdub_bounds(8.0, 16.0, 4.0), (8.0, 16.0));
    }

    #[test]
    fn lane_target_maps_cc1_to_mod_wheel() {
        let cc = |cc, value| LiveEvent::ControlChange { cc, value };
        assert_eq!(
            lane_target_for(&cc(1, 5)),
            Some(MidiAutomationTarget::ModWheel)
        );
        assert_eq!(
            lane_target_for(&cc(64, 127)),
            Some(MidiAutomationTarget::Cc(64))
        );
        assert_eq!(
            lane_target_for(&LiveEvent::PitchBend(8192)),
            Some(MidiAutomationTarget::PitchBend)
        );
        assert_eq!(
            lane_target_for(&LiveEvent::NoteOn {
                note: 60,
                velocity: 90,
                channel: 0
            }),
            None
        );
        assert_eq!(
            lane_target_for(&LiveEvent::NoteOff {
                note: 60,
                channel: 0
            }),
            None
        );
    }

    #[test]
    fn take_naming_goes_one_past_the_highest_existing_number() {
        let names = [
            "Keys take 1",
            "Keys take 2",
            "Pads take 1",
            "Keys",
            "Keys take",
        ];
        assert_eq!(take_name("Keys", names.iter().copied()), "Keys take 3");
        assert_eq!(take_name("Bass", names.iter().copied()), "Bass take 1");
        let after_a_delete = ["Keys take 2", "Keys take 4 (edited)"];
        assert_eq!(
            take_name("Keys", after_a_delete.into_iter()),
            "Keys take 5",
            "the gap and the deleted takes' numbers are not counted"
        );
        let renamed = ["Keys take 4294967295"];
        assert_eq!(
            take_name("Keys", renamed.into_iter()),
            "Keys take 4294967295",
            "a renamed clip cannot overflow the count"
        );
    }

    fn event(event: LiveEvent, channel: u8, song_beat: f64) -> CapturedEvent {
        CapturedEvent {
            event,
            lane: 1,
            device: 1,
            channel,
            song_beat,
            frame_clock: 0,
            playing: true,
        }
    }

    fn on(note: u8, channel: u8, beat: f64) -> CapturedEvent {
        let e = LiveEvent::NoteOn {
            note,
            velocity: 100,
            channel,
        };
        event(e, channel, beat)
    }

    fn off(note: u8, channel: u8, beat: f64) -> CapturedEvent {
        event(LiveEvent::NoteOff { note, channel }, channel, beat)
    }

    fn expr(
        note: u8,
        channel: u8,
        kind: NoteExpressionKind,
        value: f32,
        beat: f64,
    ) -> CapturedEvent {
        let e = LiveEvent::NoteExpression {
            note,
            channel,
            kind,
            value,
        };
        event(e, channel, beat)
    }

    fn curve(note: &MidiNote, kind: NoteExpressionKind) -> Option<&NoteExpression> {
        note.expressions.iter().find(|e| e.kind == kind)
    }

    fn take() -> MidiTake {
        MidiTake::start(1, 0.0, 0.0, std::iter::empty())
    }

    #[test]
    fn a_scripted_mpe_note_keeps_tuning_and_a_pressure_curve_from_offset_zero() {
        use NoteExpressionKind as K;
        let mut t = take();
        t.apply(&on(60, 2, 1.0), None);
        for (i, v) in [0.0f32, 1.0, 2.0, 3.0].into_iter().enumerate() {
            t.apply(&expr(60, 2, K::Tuning, v, 1.0 + 0.1 * i as f64), None);
        }
        t.apply(&expr(60, 2, K::Pressure, 0.4, 1.25), None);
        t.apply(&expr(60, 2, K::Pressure, 0.8, 1.5), None);
        t.apply(&off(60, 2, 2.0), None);
        let note = &t.notes[0];
        let tuning = curve(note, K::Tuning).expect("tuning curve");
        assert_eq!(tuning.points[0].offset_beats, 0.0);
        assert_eq!(tuning.points.len(), 4);
        let pressure = curve(note, K::Pressure).expect("pressure curve");
        assert_eq!(
            pressure.points[0],
            ExpressionPoint {
                offset_beats: 0.0,
                value: 0.0
            }
        );
        assert_eq!(pressure.points.len(), 3);
        assert!((pressure.points[1].offset_beats - 0.25).abs() < 1e-5);
        assert_eq!(pressure.points[2].value, 0.8);
    }

    #[test]
    fn two_notes_on_one_key_on_two_channels_keep_separate_curves() {
        use NoteExpressionKind as K;
        let mut t = take();
        t.apply(&on(60, 2, 1.0), None);
        t.apply(&on(60, 3, 1.0), None);
        t.apply(&expr(60, 2, K::Pressure, 0.5, 1.0), None);
        t.apply(&expr(60, 3, K::Pressure, 0.9, 1.0), None);
        t.apply(&off(60, 2, 2.0), None);
        t.apply(&off(60, 3, 2.0), None);
        assert_eq!(
            curve(&t.notes[0], K::Pressure).unwrap().points[0].value,
            0.5
        );
        assert_eq!(
            curve(&t.notes[1], K::Pressure).unwrap().points[0].value,
            0.9
        );
    }

    #[test]
    fn an_expression_for_no_open_note_is_ignored() {
        let mut t = take();
        t.apply(&expr(60, 2, NoteExpressionKind::Pressure, 0.5, 1.0), None);
        assert!(t.notes.is_empty());
    }

    #[test]
    fn values_are_clamped_to_the_kinds_range() {
        use NoteExpressionKind as K;
        let mut t = take();
        t.apply(&on(60, 2, 1.0), None);
        t.apply(&expr(60, 2, K::Tuning, 99.0, 1.0), None);
        t.apply(&off(60, 2, 2.0), None);
        assert_eq!(curve(&t.notes[0], K::Tuning).unwrap().points[0].value, 48.0);
    }

    #[test]
    fn closing_a_note_thins_changes_under_the_tolerance_and_keeps_first_and_last() {
        use NoteExpressionKind as K;
        let mut t = take();
        t.apply(&on(60, 2, 1.0), None);
        for (i, v) in [0.0f32, 0.002, 0.003, 0.5, 0.502, 0.503]
            .into_iter()
            .enumerate()
        {
            t.apply(&expr(60, 2, K::Pressure, v, 1.0 + 0.1 * i as f64), None);
        }
        t.apply(&off(60, 2, 2.0), None);
        let values: Vec<f32> = curve(&t.notes[0], K::Pressure)
            .unwrap()
            .points
            .iter()
            .map(|p| p.value)
            .collect();
        assert_eq!(values, vec![0.0, 0.5, 0.503]);
    }

    #[test]
    fn a_2000_point_vibrato_is_capped_by_doubling_the_tolerance() {
        use NoteExpressionKind as K;
        let mut e = NoteExpression {
            kind: K::Tuning,
            points: (0..2000)
                .map(|i| ExpressionPoint {
                    offset_beats: i as f32 * 0.001,
                    value: 0.5 * (i as f32 * 0.3).sin(),
                })
                .collect(),
        };
        e.thin(K::Tuning.thin_tolerance());
        assert!(e.points.len() <= crate::midi_clip::MAX_EXPRESSION_POINTS);
        assert!(e.points.len() > 2);
        assert_eq!(e.points[0].offset_beats, 0.0);
        assert!((e.points.last().unwrap().offset_beats - 1.999).abs() < 1e-4);
    }

    #[test]
    fn a_note_released_before_its_press_in_a_loop_runs_to_the_loop_end() {
        let range = Some((8.0, 9.0));
        let mut t = take();
        t.apply(&on(60, 0, 8.8), range);
        t.apply(&off(60, 0, 8.1), range);
        assert!(
            (t.notes[0].length_beats - 0.2).abs() < 1e-4,
            "{:?}",
            t.notes
        );
        let mut t = take();
        t.apply(&on(60, 0, 8.8), None);
        t.apply(&off(60, 0, 8.1), None);
        assert_eq!(t.notes[0].length_beats, 0.0, "no loop: as before");
    }

    #[test]
    fn a_curve_that_ends_flat_at_neutral_is_removed() {
        use NoteExpressionKind as K;
        let mut t = take();
        t.apply(&on(60, 2, 1.0), None);
        t.apply(&expr(60, 2, K::Brightness, 0.5, 1.0), None);
        t.apply(&expr(60, 2, K::Brightness, 0.5, 1.5), None);
        t.apply(&off(60, 2, 2.0), None);
        assert!(t.notes[0].expressions.is_empty());
    }

    #[test]
    fn value_at_steps_before_between_and_after_the_points() {
        let e = NoteExpression {
            kind: NoteExpressionKind::Tuning,
            points: vec![
                ExpressionPoint {
                    offset_beats: 0.0,
                    value: 1.0,
                },
                ExpressionPoint {
                    offset_beats: 0.5,
                    value: 2.0,
                },
            ],
        };
        assert_eq!(e.value_at(-1.0), 1.0);
        assert_eq!(e.value_at(0.0), 1.0);
        assert_eq!(e.value_at(0.49), 1.0);
        assert_eq!(e.value_at(0.5), 2.0);
        assert_eq!(e.value_at(9.0), 2.0);
    }

    #[test]
    fn controller_percent_scales_cc_and_pitch_bend() {
        let cc = LiveEvent::ControlChange { cc: 7, value: 127 };
        assert_eq!(controller_percent(&cc), 100.0);
        let half = LiveEvent::ControlChange { cc: 7, value: 0 };
        assert_eq!(controller_percent(&half), 0.0);
        assert_eq!(controller_percent(&LiveEvent::PitchBend(16383)), 100.0);
        let centre = controller_percent(&LiveEvent::PitchBend(8192));
        assert!((centre - 50.0).abs() < 0.01);
    }
}
