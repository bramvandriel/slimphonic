//! How a MIDI clip's written notes are played: the clip's performance settings (a master
//! switch, a seed, and one block per section) and whether its notes go through the track's
//! MIDI effects. Pure data: the piano roll's pane edits it, `project.rs` saves it, and every
//! carrier of a clip's content (`MidiClip::expansion_key`, `snapshot_clone`, the app undo's
//! clip snapshot, the piano roll's `UndoSnapshot`, `clone_midi_clip_with`) takes it whole,
//! so a new section touches only this file and the project mapping.

use crate::midi_clip::{ExpandedNote, MidiNote};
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

/// A clip's performance settings. A new clip's are all off ([`Performance::new`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Performance {
    /// The master switch: off, the clip plays as written whatever the sections say.
    pub(crate) enabled: bool,
    /// Every random draw of the clip derives from it; kept by a copy, so the copy plays alike.
    pub(crate) seed: u64,
    /// Each loop pass draws anew instead of repeating the first.
    pub(crate) vary_per_pass: bool,
    pub(crate) velocity: Velocity,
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
            velocity: Velocity::default(),
        }
    }

    /// No note would change: the master switch is off, or every section is.
    pub(crate) fn is_neutral(&self) -> bool {
        !self.enabled || !self.velocity.enabled
    }

    /// Streams every value into `hasher`, floats by their bits. Destructured, so a new
    /// field must be named here.
    pub(crate) fn hash_into(&self, hasher: &mut impl Hasher) {
        let Self {
            enabled,
            seed,
            vary_per_pass,
            velocity,
        } = self;
        (enabled, seed, vary_per_pass).hash(hasher);
        velocity.hash_into(hasher);
    }
}

/// The notes `expanded` (one placement's [`crate::midi_clip::expand_notes`] of `written`)
/// play under `performance`: each section in the plan's fixed order, a section switched off
/// passing its input through. Pure, so a clip placed twice performs alike.
pub(crate) fn perform(
    expanded: Vec<ExpandedNote>,
    written: &[MidiNote],
    performance: &Performance,
) -> Vec<ExpandedNote> {
    if !performance.enabled {
        return expanded;
    }
    velocity(expanded, written, &performance.velocity)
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
