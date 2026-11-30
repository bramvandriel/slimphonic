//! Grid assist's one rule, pure: which target a key played at a song beat
//! belongs to, whether it is held until that target, and where a recorded
//! note lands. The live hold on the audio thread and the record quantize
//! both call this file, so what is heard and what is recorded agree.
//!
//! A step is the span between two neighbouring lines of the song grid,
//! the lines `span_edit::SnapGrid` snaps to: the multiples of `1/division`
//! of a quarter from song beat 0, plus every bar line. Beside a bar line
//! that falls between grid lines a step is short (7/8 at division 1: lines
//! at 3, 3.5 and 4), and the zones are fractions of the step as it is.
//! Each step has two targets, its start and its centre, and four zones:
//!
//! | Position in the step | Target | Live |
//! |---|---|---|
//! | `[0, 1/3)` | the step's start | sounds at once |
//! | `[1/3, 1/2)` | the centre | held until the centre |
//! | `[1/2, 2/3)` | the centre | sounds at once |
//! | `[2/3, 1)` | the next step (this step's end) | held until it |
//!
//! Every zone owns its lower edge, as a step owns its start line: a key
//! exactly on a line or on the centre is then on its own target (no hold,
//! no move), and a key exactly on 1/3 or 2/3 counts as early for the
//! target ahead. One convention for every edge, so no edge is in two zones
//! or in none.
//!
//! Pure `f64` arithmetic on song beats with no allocation, so the audio
//! thread may call it. The loop end is the callers' rule (a target on the
//! loop end plays at the loop start): they get the target beat and map it.

use crate::span_edit;
use crate::time_signature::TimeSignature;

/// Where a key played in a step goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// The step's start line.
    Step,
    /// The middle of the step.
    Centre,
    /// The step's end line, the next step's start.
    NextStep,
}

/// The first third ends here: from it on a key is early for the centre.
const CENTRE_EARLY_FROM: f64 = 1.0 / 3.0;
/// The centre itself: from it on a key is late for the centre.
const CENTRE: f64 = 0.5;
/// From here on a key is early for the next step.
const NEXT_STEP_EARLY_FROM: f64 = 2.0 / 3.0;

/// The grid step holding `beat`: the line at or before it and the first
/// line after it, in song beats, so `start <= beat < end`.
pub(crate) fn step_at(beat: f64, division: u32, meter: TimeSignature) -> (f64, f64) {
    // The exact f64 step; SnapGrid works from an f32 one, which agrees to
    // f32 precision (the tests sweep every grid against `span_edit::snap`).
    let step = 1.0 / division.max(1) as f64;
    span_edit::lines_around(beat, step, meter.quarters_per_bar())
}

/// Where `beat` lies in its step, `0.0..1.0` of the step's length.
pub(crate) fn position_in_step(beat: f64, division: u32, meter: TimeSignature) -> f64 {
    let (start, end) = step_at(beat, division, meter);
    position_between(beat, start, end)
}

fn position_between(beat: f64, start: f64, end: f64) -> f64 {
    (beat - start) / (end - start)
}

/// The target of a key at `position` (`0.0..1.0`) in its step.
pub(crate) fn target(position: f64) -> Target {
    if position < CENTRE_EARLY_FROM {
        Target::Step
    } else if position < NEXT_STEP_EARLY_FROM {
        Target::Centre
    } else {
        Target::NextStep
    }
}

/// Whether a key at `position` in its step is held until its target: it is
/// early for the centre or for the next step.
pub(crate) fn held(position: f64) -> bool {
    (CENTRE_EARLY_FROM..CENTRE).contains(&position) || position >= NEXT_STEP_EARLY_FROM
}

/// The song beat a key played at `beat` belongs on.
pub(crate) fn target_beat(beat: f64, division: u32, meter: TimeSignature) -> f64 {
    let (start, end) = step_at(beat, division, meter);
    match target(position_between(beat, start, end)) {
        Target::Step => start,
        Target::Centre => start + (end - start) * CENTRE,
        Target::NextStep => end,
    }
}

/// A recorded note's start moved towards its target by `strength`
/// (`0.0..=1.0`): at 0 the start as played, bit for bit, at 1 exactly the
/// target, in between that share of the way.
pub(crate) fn recorded(start: f64, division: u32, meter: TimeSignature, strength: f64) -> f64 {
    blend(start, target_beat(start, division, meter), strength)
}

/// `start` moved towards `target` by `strength` (`0.0..=1.0`). Both ends are returned as they
/// are, not through the blend, whose rounding could miss either by an ulp.
pub(crate) fn blend(start: f64, target: f64, strength: f64) -> f64 {
    if strength <= 0.0 {
        return start;
    }
    if strength >= 1.0 {
        return target;
    }
    start + (target - start) * strength
}

/// The piano roll's Quantize settings, saved per user (`settings.rs`): what "Quantize now" does.
/// `strength` is `0.0..=1.0` (`blend`); `keep_length` matters only with `starts` and without
/// `ends`.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct QuantizeSettings {
    pub strength: f32,
    pub starts: bool,
    pub ends: bool,
    pub keep_length: bool,
}

impl Default for QuantizeSettings {
    fn default() -> Self {
        Self {
            strength: 1.0,
            starts: true,
            ends: false,
            keep_length: true,
        }
    }
}

impl QuantizeSettings {
    /// Whether a press can move anything.
    pub(crate) fn does_anything(self) -> bool {
        self.starts || self.ends
    }

    /// For the menu entry's hover: "starts, 100 %".
    pub(crate) fn summary(self) -> String {
        let what = match (self.starts, self.ends) {
            (false, false) => "nothing (Starts and Ends are off)",
            (true, false) if !self.keep_length => "starts, ends stay",
            (true, false) => "starts",
            (false, true) => "ends",
            (true, true) => "starts and ends",
        };
        format!("{what}, {} %", (self.strength * 100.0).round())
    }
}

/// How far `recorded` moves a note's start; its end moves by the same
/// amount, so the note keeps its length (`midi_take::RecordQuantize`).
pub(crate) fn recorded_shift(
    start: f64,
    division: u32,
    meter: TimeSignature,
    strength: f64,
) -> f64 {
    recorded(start, division, meter, strength) - start
}

#[cfg(test)]
mod tests;
