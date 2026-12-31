//! Drum kits: whether an `.sfz` is one, told by its file name and the names of its sounds, and
//! what a kit's pads play of one.

use crate::{SfzInstrument, SfzRegion};

/// One row per drum: a sound name holding any of a row's words counts that drum once.
const DRUM_WORDS: &[&[&str]] = &[
    &["kick", "bass drum", "bassdr", "bd", "bdrum"],
    &["snare", "snr"],
    &["hat", "hh"],
    &["tom"],
    &["crash", "cym", "ride", "splash", "china"],
    &["clap", "snap"],
    &["conga", "bongo", "timbal", "cajon", "djem", "taiko", "dhol"],
    &["shak", "tamb", "marac", "cabasa"],
    &[
        "cowbell", "agogo", "wood", "block", "clave", "guiro", "triang",
    ],
    &["gong", "anvil", "sleigh", "ratch", "whip"],
    &["rim", "stick"],
];

/// Instruments called drums that are played as melodies.
const TUNED_DRUMS: &[&str] = &["steel", "tongue", "hang"];

/// `text` in lower case, a space where a capital follows a small letter ("SteelDrum").
fn words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut after_small = false;
    for c in text.chars() {
        if after_small && c.is_ascii_uppercase() {
            out.push(' ');
        }
        after_small = c.is_ascii_lowercase();
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// Whether `word` begins a word somewhere in `text`.
fn holds(text: &str, word: &str) -> bool {
    text.match_indices(word)
        .any(|(at, _)| !text[..at].ends_with(|c: char| c.is_ascii_lowercase()))
}

/// Cuts `instrument` down to what a drum kit plays of it, `keys` being those of the pads that
/// play it, in pad order: for each the regions sounding on it at the starting key switch, on
/// that key alone and without a key switch. A region a controller starts goes to the first
/// pad it covers only.
pub fn keep_kit_keys(instrument: &mut SfzInstrument, keys: &[u8]) {
    let regions = std::mem::take(&mut instrument.regions);
    let mut started = vec![false; regions.len()];
    for &key in keys {
        let key = i32::from(key);
        for (region, started) in regions.iter().zip(&mut started) {
            if !region.plays_at_start() || !region.covers_key(key) {
                continue;
            }
            if !region.on_cc.is_empty() && std::mem::replace(started, true) {
                continue;
            }
            instrument.regions.push(SfzRegion {
                lokey: Some(key),
                hikey: Some(key),
                sw_last: None,
                sw_lolast: None,
                sw_hilast: None,
                sw_lokey: None,
                sw_hikey: None,
                sw_default: None,
                ..region.clone()
            });
        }
    }
}

/// Whether the file called `name`, whose samples and region and group labels are `sounds`, is
/// a drum kit: its name says so, or its sounds name two different drums.
pub fn is_drum_kit<'a>(name: &str, sounds: impl IntoIterator<Item = &'a str>) -> bool {
    let mut name = words(name).replace(|c: char| !c.is_ascii_alphabetic(), " ");
    for tuned in TUNED_DRUMS {
        for drum in [format!("{tuned} drum"), format!("{tuned}drum")] {
            name = name.replace(&drum, " ");
        }
    }
    let kit = name.split(' ').any(|word| word == "kit" || word == "kits");
    if kit || name.contains("drum") || name.contains("percussion") {
        return true;
    }
    let mut found = [false; DRUM_WORDS.len()];
    for sound in sounds {
        let sound = words(sound);
        for (found, drum) in found.iter_mut().zip(DRUM_WORDS) {
            *found |= drum.iter().any(|word| holds(&sound, word));
        }
    }
    found.iter().filter(|found| **found).count() >= 2
}
