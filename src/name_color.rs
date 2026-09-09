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

/// Each character's maximum contribution to the final hue, by position
/// (0-indexed) — the first letter alone picks a spot anywhere on the full
/// circle; every letter after it can only *nudge* that spot, by a
/// steadily shrinking amount: a tenth of the previous letter's swing,
/// bottoming out at (and then staying) `FOURTH_PLUS_SWING` from the
/// fourth letter on. So "Vital" and "Viola" (differing at letter 3) land
/// noticeably apart, while "Vital" and "Vitals" (differing only at
/// letter 6) land almost on top of each other.
const FIRST_LETTER_SWING: f64 = 360.0;
const SECOND_LETTER_SWING: f64 = 25.0;
const THIRD_LETTER_SWING: f64 = 2.5;
const FOURTH_PLUS_SWING: f64 = 0.25;

/// Extra nudge from the name's very last character specifically —
/// without this, two names sharing every letter but the last ("Vital A" /
/// "Vital B") would land almost on top of each other once both are
/// past the fourth letter. Deliberately the same size as
/// `THIRD_LETTER_SWING`: enough to tell such names apart, not so much
/// that it dominates the way the first few letters do.
const LAST_CHAR_SWING: f64 = THIRD_LETTER_SWING;

/// Maps a lowercased alphanumeric character to a value in `[0, 1)` —
/// letters spread across the full range, digits across their own; the
/// exact mapping doesn't matter beyond being stable and reasonably
/// spread out, since it's only ever used as a fraction of a swing.
fn char_fraction(ch: char) -> f64 {
    match ch {
        'a'..='z' => (ch as u32 - 'a' as u32) as f64 / 26.0,
        '0'..='9' => (ch as u32 - '0' as u32) as f64 / 10.0,
        _ => 0.0,
    }
}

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

    let mut hue = 0.0f64;
    for (i, &ch) in normalized.iter().enumerate() {
        let swing = match i {
            0 => FIRST_LETTER_SWING,
            1 => SECOND_LETTER_SWING,
            2 => THIRD_LETTER_SWING,
            _ => FOURTH_PLUS_SWING,
        };
        hue += char_fraction(ch) * swing;
    }
    // Last character gets its own (small) additional say, on top of
    // whatever positional swing it already contributed above.
    hue += char_fraction(*normalized.last().unwrap()) * LAST_CHAR_SWING;

    hue.rem_euclid(360.0) as f32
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

/// Scales `base_color`'s OKLCH lightness by `t` (`0.0` = black, `1.0` =
/// unchanged) — chroma and hue stay exactly as `base_color`'s. Used for
/// the mixer's VU-meter-style knob fills (`ui/mixer.rs`): the channel's
/// (or Master's) own color at full brightness when the signal is loud,
/// fading to black as it quiets down — but written generally, so it
/// works on any `Color32`, not just one of this module's own
/// name-derived ones.
pub fn scale_lightness(base_color: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let srgb = Srgb::new(base_color.r() as f32 / 255.0, base_color.g() as f32 / 255.0, base_color.b() as f32 / 255.0);
    let oklch: Oklch = srgb.into_color();
    let dimmed = Oklch::new(oklch.l * t, oklch.chroma, oklch.hue);
    let out: Srgb = dimmed.into_color();
    let out = out.into_format::<u8>();
    Color32::from_rgb(out.red, out.green, out.blue)
}

/// Moves `base_color`'s OKLCH lightness *up* toward white by `t` (`0.0`
/// = unchanged, `1.0` = pure white) — hue and chroma stay as `base_
/// color`'s, same idea as `scale_lightness` but toward the opposite end
/// of the lightness range. Used for a sample clip's waveform
/// (`ui/tracks.rs`'s `draw_lane`): the same hue as its border
/// (`color_for_name`), lightened partway toward white rather than
/// either the saturated border color itself or a flat, unrelated grey.
pub fn lighten_toward_white(base_color: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let srgb = Srgb::new(base_color.r() as f32 / 255.0, base_color.g() as f32 / 255.0, base_color.b() as f32 / 255.0);
    let oklch: Oklch = srgb.into_color();
    let lightened = Oklch::new(oklch.l + (1.0 - oklch.l) * t, oklch.chroma, oklch.hue);
    let out: Srgb = lightened.into_color();
    let out = out.into_format::<u8>();
    Color32::from_rgb(out.red, out.green, out.blue)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hue_diff(a: f32, b: f32) -> f32 {
        let d = (a - b).rem_euclid(360.0);
        d.min(360.0 - d)
    }

    #[test]
    fn same_name_always_gives_the_same_hue() {
        assert_eq!(weighted_hue("Vital"), weighted_hue("Vital"));
    }

    #[test]
    fn a_different_first_letter_moves_the_hue_a_lot() {
        // The first letter alone spans the full circle, so two names
        // starting with letters roughly opposite each other in the
        // alphabet should land far apart on the hue circle too.
        let diff = hue_diff(weighted_hue("Aardvark"), weighted_hue("Marmot"));
        assert!(diff > 90.0, "expected a large hue difference, got {diff}");
    }

    #[test]
    fn names_differing_only_past_the_fourth_letter_land_close_together() {
        let diff = hue_diff(weighted_hue("Vitals"), weighted_hue("Vitalz"));
        assert!(diff < 5.0, "expected a small hue difference, got {diff}");
    }

    #[test]
    fn a_different_last_letter_is_still_noticeably_different() {
        // Same first three letters (so the same dominant swings), only
        // the trailing letter changes — the last-character term should
        // still pull these apart by a small but real amount. ('C'/'D'
        // rather than 'A'/'B': 'a' maps to the very bottom of the
        // per-letter fraction range, so it understates the general case.)
        let diff = hue_diff(weighted_hue("Vital C"), weighted_hue("Vital D"));
        assert!(diff > 0.05, "expected a small but nonzero hue difference, got {diff}");
    }

    #[test]
    fn leading_digits_are_ignored_like_before() {
        assert_eq!(weighted_hue("3. Bass"), weighted_hue("Bass"));
        assert_eq!(weighted_hue("12 Bass"), weighted_hue("Bass"));
    }

    #[test]
    fn empty_or_symbols_only_name_does_not_panic() {
        assert_eq!(weighted_hue(""), 0.0);
        assert_eq!(weighted_hue("--.."), 0.0);
    }

    #[test]
    fn scale_lightness_of_zero_is_essentially_black() {
        // Not bit-for-bit pure black: L=0 with nonzero chroma is
        // technically out-of-gamut, so the OKLCH round-trip back to
        // sRGB can leave a barely-visible tint rather than (0,0,0) —
        // deliberately not special-cased away, so this just checks
        // "very dark", not "exactly black".
        let base = color_for_name("Vital");
        let scaled = scale_lightness(base, 0.0);
        assert!(scaled.r() <= 40 && scaled.g() <= 40 && scaled.b() <= 40, "expected a near-black color, got {scaled:?}");
    }

    #[test]
    fn scale_lightness_of_one_is_unchanged() {
        let base = color_for_name("Vital");
        let scaled = scale_lightness(base, 1.0);
        // Round-tripping through OKLCH can shift a channel by a hair of
        // rounding error — allow a tiny tolerance rather than demanding
        // bit-for-bit equality.
        for (a, b) in [(base.r(), scaled.r()), (base.g(), scaled.g()), (base.b(), scaled.b())] {
            assert!((a as i16 - b as i16).abs() <= 1, "expected t=1.0 to leave the color essentially unchanged, got {base:?} -> {scaled:?}");
        }
    }

    #[test]
    fn scale_lightness_in_between_is_dimmer_but_not_black() {
        let base = color_for_name("Vital");
        let half = scale_lightness(base, 0.5);
        assert_ne!(half, Color32::BLACK);
        assert_ne!(half, base);
    }

    #[test]
    fn lighten_toward_white_of_zero_is_unchanged() {
        let base = color_for_name("Vital");
        let lightened = lighten_toward_white(base, 0.0);
        for (a, b) in [(base.r(), lightened.r()), (base.g(), lightened.g()), (base.b(), lightened.b())] {
            assert!((a as i16 - b as i16).abs() <= 1, "expected t=0.0 to leave the color essentially unchanged, got {base:?} -> {lightened:?}");
        }
    }

    #[test]
    fn lighten_toward_white_of_one_is_essentially_white() {
        // Not bit-for-bit pure white: L=1 with nonzero chroma is
        // technically out-of-gamut, so the OKLCH round-trip back to
        // sRGB can leave one channel short of 255 — same "essentially,
        // not exactly" caveat as `scale_lightness_of_zero_is_
        // essentially_black`, just at the opposite end.
        let base = color_for_name("Vital");
        let lightened = lighten_toward_white(base, 1.0);
        assert!(lightened.r() >= 200 && lightened.g() >= 200 && lightened.b() >= 200, "expected a near-white color, got {lightened:?}");
    }

    #[test]
    fn lighten_toward_white_in_between_is_brighter_but_keeps_the_hue_recognizable() {
        let base = color_for_name("Vital");
        let half = lighten_toward_white(base, 0.55);
        assert_ne!(half, Color32::WHITE);
        assert_ne!(half, base);
        // Brighter than the base color in every channel that wasn't
        // already maxed out — lightening should never make a channel
        // darker.
        assert!(half.r() >= base.r() && half.g() >= base.g() && half.b() >= base.b());
    }
}
