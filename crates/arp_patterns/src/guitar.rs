//! A held chord as a guitarist grips it in open position (standard tuning, frets 0 to 4), and
//! the two ways of playing the grip: strummed, and picked note by note.

use crate::{Pattern, Tone, MAX_STEP_TONES};

/// The open strings E A D G B E, as pitches.
pub(crate) const STRINGS: [u8; 6] = [40, 45, 50, 55, 59, 64];
const FRETS: u8 = 4;
/// The string each of Picking's eight steps plays: bass, then G (3), B (4), G, high E (5),
/// G, B, G. The bass's 0 is below every other string, so it resolves to the lowest sounding.
const PICKING: [usize; 8] = [0, 3, 4, 3, 5, 3, 4, 3];

/// The grip of the `held` pitches (low to high): each string's pitch, or `None` muted.
///
/// The bass is the lowest held note's class on the lowest string that has it; each higher
/// string takes the lowest fret that sounds a held class above the string below, within two
/// octaves of the bass; a class still missing takes over a doubled tone's string or the
/// fifth's. The whole grip then moves by octaves so the bass is the lowest held note as
/// written: never below what was typed, never more than two octaves above it. A single pitch
/// class is that note alone.
pub(crate) fn grip(held: &[u8]) -> [Option<u8>; 6] {
    let mut slots = [None; 6];
    let Some(&lowest) = held.first() else {
        return slots;
    };
    let classes = held.iter().fold(0u16, |mask, &p| mask | 1 << (p % 12));
    // The pitch of `class` on `string`, if it lies within the frets.
    let on_string = |string: usize, class: u8| {
        let open = STRINGS[string];
        let fret = (class + 12 - open % 12) % 12;
        (fret <= FRETS).then_some(open + fret)
    };
    // Always one of the lowest three strings.
    let Some((bass_string, bass)) = (0..6).find_map(|s| on_string(s, lowest % 12).map(|p| (s, p)))
    else {
        return slots;
    };
    if classes.count_ones() == 1 {
        slots[bass_string] = Some(lowest);
        return slots;
    }
    slots[bass_string] = Some(bass);
    let top = bass + 24;
    let mut last = bass;
    for s in bass_string + 1..6 {
        let found = (STRINGS[s]..=STRINGS[s] + FRETS)
            .find(|&p| classes & (1 << (p % 12)) != 0 && p > last && p <= top);
        if let Some(p) = found {
            slots[s] = found;
            last = p;
        }
    }
    for class in held.iter().map(|&p| p % 12) {
        if slots.iter().flatten().any(|&p| p % 12 == class) {
            continue;
        }
        for s in bass_string + 1..6 {
            let (Some(own), Some(new)) = (slots[s], on_string(s, class)) else {
                continue;
            };
            let spare = own % 12 == (bass + 7) % 12
                || slots
                    .iter()
                    .flatten()
                    .filter(|&&p| p % 12 == own % 12)
                    .count()
                    > 1;
            let below = slots[..s].iter().flatten().next_back();
            let above = slots[s + 1..].iter().flatten().next();
            if spare
                && below.is_none_or(|&b| new > b)
                && above.is_none_or(|&a| new < a)
                && new <= top
            {
                slots[s] = Some(new);
                break;
            }
        }
    }
    let shift = i16::from(lowest) - i16::from(bass);
    slots.map(|slot| {
        slot.and_then(|p| u8::try_from(i16::from(p) + shift).ok())
            .filter(|&p| p <= 127)
    })
}

/// The string Picking's step `k` of eight plays: its own, or the nearest sounding one below.
fn picked(slots: &[Option<u8>; 6], k: usize) -> Option<usize> {
    slots[..=PICKING[k]]
        .iter()
        .rposition(Option::is_some)
        .or_else(|| slots.iter().position(Option::is_some))
}

/// [`crate::step`] for the two guitar patterns: Strum every sounding string, low to high;
/// Picking one string, ringing until its next turn.
pub(crate) fn step(
    pattern: Pattern,
    step: u32,
    held: &[u8],
    out: &mut [Tone; MAX_STEP_TONES],
) -> usize {
    let slots = grip(held);
    // A string's tone stands for the held note of its pitch, else the lowest of its class.
    let tone = |pitch: u8, rings: u8| {
        let index = held
            .iter()
            .position(|&h| h == pitch)
            .or_else(|| held.iter().position(|&h| h % 12 == pitch % 12))
            .unwrap_or(0);
        Tone {
            index,
            semitones: i16::from(pitch) - i16::from(held[index]),
            rings,
        }
    };
    if pattern == Pattern::GuitarStrum {
        let mut count = 0;
        for pitch in slots.into_iter().flatten() {
            out[count] = tone(pitch, 1);
            count += 1;
        }
        return count;
    }
    let k = (step % 8) as usize;
    let Some((string, pitch)) = picked(&slots, k).and_then(|s| slots[s].map(|p| (s, p))) else {
        return 0;
    };
    let rings = (1..8)
        .find(|&d| picked(&slots, (k + d) % 8) == Some(string))
        .unwrap_or(8);
    out[0] = tone(pitch, rings as u8);
    1
}
