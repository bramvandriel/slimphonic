//! Derives a stable, pleasant color purely from a name string — the same
//! name always produces the same color, with no color ever stored
//! explicitly. Used today for MIDI clips (so a clip's color in the
//! library list matches its color on every channel lane it's placed on),
//! but written as a general-purpose function for whatever else wants
//! "color this thing consistently by its name" later.
//!
//! All generated colors share one lightness and chroma in OKLCH space —
//! only the hue varies — so the whole family reads as "belonging
//! together" (similar brightness/vividness) the way a hand-picked palette
//! would, rather than the harsh, uneven mix a naive RGB hash produces.
//! The shared L/C are lifted directly from this project's existing MIDI-
//! clip purple (`#9C6ADE`), so a freshly-named clip's color sits in the
//! same family as clips that predate this feature.

use eframe::egui::Color32;
use palette::{IntoColor, Oklch, Srgb};

/// Lightness and chroma of the existing `midi_clip_fill` purple
/// (`#9C6ADE`) in OKLCH — every generated color reuses these, varying
/// only the hue.
const BASE_LIGHTNESS: f32 = 0.6276;
const BASE_CHROMA: f32 = 0.1724;

/// How much earlier characters dominate the hash: each subsequent
/// character's base weight is this fraction of the previous one's.
const DECAY: f64 = 0.80;
/// Extra weight added on top of the decayed base weight for the very
/// last character, and the one before it — without this, a pure
/// left-to-right decay makes trailing characters nearly weightless for
/// any name longer than a handful of letters, so two names differing
/// only in their last letter (like "Vital A" / "Vital B") would collapse
/// to almost the same hue.
const LAST_CHAR_BOOST: f64 = 1.2;
const SECOND_LAST_CHAR_BOOST: f64 = 0.6;
/// Scales the weighted character sum into a hue spread across the full
/// circle — chosen empirically so a one-character difference in a
/// heavily-weighted position (like the final letter) shifts the hue by a
/// clearly visible but not jarring amount.
const HUE_SCALE: f64 = 47.0;

/// A stable hue in `[0, 360)` derived purely from `name`'s characters.
/// Not case-sensitive; dashes and dots are stripped entirely; a leading
/// run of digits is stripped (so "3. Bass" and "12 Bass" hash the same as
/// "Bass"), but trailing digits are kept as meaningful — "Loop 2" and
/// "Loop 3" get different hues, same as "Vital A" and "Vital B" do.
fn weighted_hue(name: &str) -> f32 {
    let cleaned: String = name.chars().filter(|c| *c != '-' && *c != '.').collect();
    let no_leading_digits = cleaned.trim_start().trim_start_matches(|c: char| c.is_ascii_digit());
    let normalized: Vec<char> = no_leading_digits.trim().to_lowercase().chars().collect();
    if normalized.is_empty() {
        return 0.0;
    }

    let n = normalized.len();
    let mut acc = 0.0f64;
    let mut total_weight = 0.0f64;
    for (i, ch) in normalized.iter().enumerate() {
        let mut weight = DECAY.powi(i as i32);
        match n - 1 - i {
            0 => weight += LAST_CHAR_BOOST,
            1 => weight += SECOND_LAST_CHAR_BOOST,
            _ => {}
        }
        acc += weight * (*ch as u32 as f64);
        total_weight += weight;
    }
    let mean = acc / total_weight;
    ((mean * HUE_SCALE).rem_euclid(360.0)) as f32
}

/// The color for `name` — same OKLCH lightness/chroma as every other
/// name's color, hue picked from `weighted_hue`.
pub fn color_for_name(name: &str) -> Color32 {
    let hue = weighted_hue(name);
    let oklch = Oklch::new(BASE_LIGHTNESS, BASE_CHROMA, hue);
    let srgb: Srgb = oklch.into_color();
    let srgb = srgb.into_format::<u8>();
    Color32::from_rgb(srgb.red, srgb.green, srgb.blue)
}
