//! The grand's unison: a second voice per note that reads the root on the other side of the key,
//! re-pitched by at most three semitones, detuned by register and panned opposite (it reads the
//! recording's channels swapped), so one key sounds like a few strings that are not quite
//! alike. Its amount follows Width (`width::unison_amount`). The electric piano has none.

use crate::keymap::{self, KeyPlan};
use crate::set::SoundSet;

/// At most this many unison voices sound; a newer note's takes a place by fading the oldest.
pub const MAX_VOICES: usize = 16;
/// The fade of the oldest unison voice a newer one displaces.
pub const FADE_SECS: f64 = 0.02;
/// The unison voice's level against its note.
pub const LEVEL_DB: f64 = -6.0;
/// The most a unison voice may re-pitch its root, in semitones.
const MAX_REPITCH: i32 = 3;
/// The lowest key with a unison (A1): below it the strings are single.
pub const LOWEST_KEY: u8 = 33;

/// The unison's detune in cents by register: 0.5 from A1, 1 from G2, 1.5 from G4, 2 from G6.
pub fn detune_cents(key: u8) -> f64 {
    match key {
        ..=32 => 0.0,
        33..=42 => 0.5,
        43..=66 => 1.0,
        67..=90 => 1.5,
        _ => 2.0,
    }
}

/// The root a unison reads for `key` whose own voice reads `plan_root`: the root on the other
/// side of the key (for a key on a root, the one below; at the bottom root, the one above).
fn other_root(set: &SoundSet, plan_root: usize, key: u8) -> Option<usize> {
    let roots = &set.roots;
    let at = roots[plan_root].midi;
    let other = if key == at {
        plan_root.checked_sub(1).or((roots.len() > 1).then_some(1))
    } else if key > at {
        (plan_root + 1 < roots.len()).then_some(plan_root + 1)
    } else {
        plan_root.checked_sub(1)
    }?;
    ((i32::from(roots[other].midi) - i32::from(key)).abs() <= MAX_REPITCH).then_some(other)
}

/// The unison's plan of every key for a host at `host_rate`, `None` where there is none: a mono
/// set, a key below `LOWEST_KEY`, or no root within reach.
pub fn plan(set: &SoundSet, own: &[KeyPlan; 128], host_rate: f64) -> [Option<KeyPlan>; 128] {
    let rate = f64::from(set.sample_rate) / host_rate;
    std::array::from_fn(|k| {
        let key = k as u8;
        if set.channels != 2 || key < LOWEST_KEY {
            return None;
        }
        let root = other_root(set, own[k].root, key)?;
        let semitones = k as f64 - f64::from(set.roots[root].midi)
            + (keymap::stretch_cents(set, k as f64) - f64::from(set.roots[root].cents)) / 100.0
            + detune_cents(key) / 100.0;
        Some(KeyPlan {
            root,
            ratio: 2f64.powf(semitones / 12.0) * rate,
        })
    })
}
