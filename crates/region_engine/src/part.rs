//! What plays a region's sound beyond the file: the player's knobs, or a Drum Kit pad's.
//! Every region belongs to one of [`PARTS`] parts ([`Region::part`](crate::Region::part)).

use envelope::AdsrParams;
use note_expression::balance_gains;

use crate::NO_LIMIT;

/// A region names its part in a `u8`.
pub(crate) const PARTS: usize = 256;

/// One part's values ([`Engine::set_part`](crate::Engine::set_part)). The default changes
/// nothing.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    /// A linear gain. It and `pan` are taken at once by a new voice; a sounding one ramps.
    pub gain: f32,
    /// A balance, -1 to 1: unity at the centre, it turns the far side down.
    pub pan: f32,
    /// Cents.
    pub tune: f32,
    /// A sounding voice glides to a new `tune`; else only the next hit takes it.
    pub glide: bool,
    /// Factors on the envelope's attack and release times: the attack's for the notes from
    /// here on, the release's for the notes released from here on. Where a controller moves an
    /// `ampeg_dynamic` envelope, that voice takes both as they are then.
    pub attack: f32,
    pub release: f32,
    /// In place of each region's amplitude envelope. A `one_shot` region is released by it.
    pub envelope: Option<AdsrParams>,
    /// Plays a region once to its end: no loop, and no note-off.
    pub run: bool,
    /// Above 0: [`Engine::choke`](crate::Engine::choke) of this part fades the other parts
    /// with the same number.
    pub choke: u8,
    /// The most notes that sound at once, the oldest going first. Not read where the part's
    /// regions set a polyphony.
    pub hit_limit: u32,
}

impl Default for Part {
    fn default() -> Self {
        Part {
            gain: 1.0,
            pan: 0.0,
            tune: 0.0,
            glide: true,
            attack: 1.0,
            release: 1.0,
            envelope: None,
            run: false,
            choke: 0,
            hit_limit: NO_LIMIT,
        }
    }
}

impl Part {
    /// With every number in range; one that is none is neutral.
    pub(crate) fn sanitized(self) -> Self {
        let in_range = |x: f32, range: (f32, f32), neutral: f32| {
            if x.is_finite() {
                x.clamp(range.0, range.1)
            } else {
                neutral
            }
        };
        Part {
            gain: in_range(self.gain, (0.0, 16.0), 1.0),
            pan: in_range(self.pan, (-1.0, 1.0), 0.0),
            tune: in_range(self.tune, (-12_000.0, 12_000.0), 0.0),
            attack: in_range(self.attack, (0.0, 100.0), 1.0),
            release: in_range(self.release, (0.0, 100.0), 1.0),
            ..self
        }
    }

    /// What `gain` and `pan` do to the left and the right output; exactly 1 at rest.
    pub(crate) fn gains(&self) -> [f32; 2] {
        let (left, right) = balance_gains(self.pan);
        [self.gain * left, self.gain * right]
    }
}
