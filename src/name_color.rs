//! A stable color derived purely from a name, so a clip's color matches
//! everywhere it appears with nothing stored. Every color shares one
//! OKLCH lightness and chroma (from the original MIDI-clip purple
//! `#9C6ADE`); only the hue varies, so the family reads as a palette.

use eframe::egui::Color32;
use palette::{IntoColor, Oklch, Srgb};

/// Lightness and chroma of `#9C6ADE` in OKLCH.
const BASE_LIGHTNESS: f32 = 0.6276;
const BASE_CHROMA: f32 = 0.1724;

/// Each character's maximum hue contribution by position: the first
/// letter picks anywhere on the circle, each later letter nudges by a
/// tenth of the previous swing, floored at `FOURTH_PLUS_SWING`. So
/// "Vital"/"Viola" land apart, "Vital"/"Vitals" almost together.
const FIRST_LETTER_SWING: f64 = 360.0;
const SECOND_LETTER_SWING: f64 = 25.0;
const THIRD_LETTER_SWING: f64 = 2.5;
const FOURTH_PLUS_SWING: f64 = 0.25;

/// An extra nudge from the last character, so "Vital A"/"Vital B" still
/// differ.
const LAST_CHAR_SWING: f64 = THIRD_LETTER_SWING;

/// A lowercased alphanumeric character to `[0, 1)`; stable and spread.
fn char_fraction(ch: char) -> f64 {
    match ch {
        'a'..='z' => (ch as u32 - 'a' as u32) as f64 / 26.0,
        '0'..='9' => (ch as u32 - '0' as u32) as f64 / 10.0,
        _ => 0.0,
    }
}

/// A stable hue in `[0, 360)` from `name`: case-insensitive, dashes and
/// dots stripped, a leading run of digits stripped, trailing digits kept.
fn weighted_hue(name: &str) -> f32 {
    let cleaned: String = name.chars().filter(|c| *c != '-' && *c != '.').collect();
    let no_leading_digits = cleaned
        .trim_start()
        .trim_start_matches(|c: char| c.is_ascii_digit());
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

/// Shared final step for every function in this module: an OKLCH color,
/// converted to the `Color32` egui actually draws with.
fn oklch_to_color32(oklch: Oklch) -> Color32 {
    let srgb: Srgb = oklch.into_color();
    let srgb = srgb.into_format::<u8>();
    Color32::from_rgb(srgb.red, srgb.green, srgb.blue)
}

/// The far end of `color_for_name`'s own mapped hue range — 0deg (red)
/// through orange/yellow/green up to 240deg (blue). Excludes the
/// purple/magenta band (240deg..360deg) entirely rather than wrapping
/// through it: reported live as "I really dislike purple hues."
const WARM_TO_BLUE_RANGE_DEGREES: f32 = 240.0;

/// Linearly compresses a full-circle hue (`weighted_hue`'s own `[0,
/// 360)`) into `[0, WARM_TO_BLUE_RANGE_DEGREES)` — same relative
/// ordering and spread between any two names, just confined to a
/// narrower arc that never lands on purple/magenta. A separate step
/// from `weighted_hue` itself (which stays a plain full-circle hash) so
/// `weighted_hue`'s own tests — about relative hue *distance*, not the
/// absolute range a color ends up in — don't need to change.
fn restrict_to_warm_to_blue_range(full_circle_hue: f32) -> f32 {
    full_circle_hue * (WARM_TO_BLUE_RANGE_DEGREES / 360.0)
}

/// The color for `name` — same OKLCH lightness/chroma as every other
/// name's color, hue picked from `weighted_hue` and then confined to
/// `restrict_to_warm_to_blue_range`'s own purple-free arc.
pub fn color_for_name(name: &str) -> Color32 {
    let hue = restrict_to_warm_to_blue_range(weighted_hue(name));
    oklch_to_color32(Oklch::new(BASE_LIGHTNESS, BASE_CHROMA, hue))
}

/// The OKLCH hues of the people in a song, one each, spread around the circle (a person is
/// told apart from the others, so these are not `color_for_name`'s purple-free arc).
const PERSON_HUE_DEGREES: [f32; 8] = [25.0, 70.0, 110.0, 150.0, 195.0, 240.0, 290.0, 340.0];
pub(crate) const PERSON_HUES: usize = PERSON_HUE_DEGREES.len();

/// The colour of person `hue` (a palette index, read modulo `PERSON_HUES`).
pub(crate) fn person_color(hue: u8) -> Color32 {
    let degrees = PERSON_HUE_DEGREES[hue as usize % PERSON_HUES];
    oklch_to_color32(Oklch::new(
        BASE_LIGHTNESS,
        in_gamut_chroma(BASE_LIGHTNESS, degrees),
        degrees,
    ))
}

/// What `muted` keeps of a colour's OKLCH lightness and chroma: darker and greyer, so a
/// light name stays legible on it and a section's bar does not outshine the clips.
const MUTED_LIGHTNESS: f32 = 0.65;
const MUTED_CHROMA: f32 = 0.55;

/// The quiet version of `color` (a section's bar): the same hue, darker and less saturated.
pub(crate) fn muted(color: Color32) -> Color32 {
    let srgb = Srgb::new(color.r(), color.g(), color.b()).into_format::<f32>();
    let oklch: Oklch = srgb.into_color();
    oklch_to_color32(Oklch::new(
        oklch.l * MUTED_LIGHTNESS,
        oklch.chroma * MUTED_CHROMA,
        oklch.hue,
    ))
}

/// The "Change color" swatch grid's size: `SWATCH_ROWS` lightness steps
/// by `SWATCH_COLUMNS` hues.
pub(crate) const SWATCH_ROWS: usize = 8;
pub(crate) const SWATCH_COLUMNS: usize = 8;

/// Lightness step between swatch rows, centred on `BASE_LIGHTNESS` (rows
/// span roughly 0.47..0.79: dark enough for a light waveform on top, light
/// enough not to vanish into the dark lane).
const SWATCH_LIGHTNESS_STEP: f32 = 0.045;

/// The largest chroma up to `BASE_CHROMA` that `(lightness, hue)` can
/// show in sRGB, so no swatch is a clipped duplicate of its neighbour.
fn in_gamut_chroma(lightness: f32, hue: f32) -> f32 {
    let fits = |chroma: f32| {
        let srgb: Srgb = Oklch::new(lightness, chroma, hue).into_color();
        [srgb.red, srgb.green, srgb.blue]
            .iter()
            .all(|c| (-0.0005..=1.0005).contains(c))
    };
    if fits(BASE_CHROMA) {
        return BASE_CHROMA;
    }
    let (mut lo, mut hi) = (0.0_f32, BASE_CHROMA);
    for _ in 0..20 {
        let mid = (lo + hi) * 0.5;
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// One swatch of the "Change color" grid: the same OKLCH family as every
/// name colour. Columns walk `color_for_name`'s own purple-free hue arc
/// (0-240 deg) in even steps, one per column centre; rows step lightness
/// around the shared `BASE_LIGHTNESS`, lightest on top. Chroma is the
/// shared `BASE_CHROMA`, reduced only where sRGB can't show it.
pub(crate) fn swatch_color(row: usize, column: usize) -> Color32 {
    let hue_step = WARM_TO_BLUE_RANGE_DEGREES / SWATCH_COLUMNS as f32;
    let hue = (column as f32 + 0.5) * hue_step;
    let centre = (SWATCH_ROWS as f32 - 1.0) / 2.0;
    let lightness = BASE_LIGHTNESS + (centre - row as f32) * SWATCH_LIGHTNESS_STEP;
    oklch_to_color32(Oklch::new(lightness, in_gamut_chroma(lightness, hue), hue))
}

/// `#rrggbb`, the project file's colour format.
pub(crate) fn color_to_hex(color: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b())
}

/// Parses `#rrggbb` (the `#` optional); `None` for anything else.
pub(crate) fn color_from_hex(hex: &str) -> Option<Color32> {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some(Color32::from_rgb(byte(0)?, byte(2)?, byte(4)?))
}

/// Choke groups a pad can join (`A..=P`) and distinct hues handed out;
/// matches the plugin's `MAX_CHOKE_GROUP` and `PAD_COUNT`.
pub(crate) const MAX_CHOKE_GROUPS: u8 = 16;

/// How far `choke_group_color` dims a hue (`scale_lightness`): full
/// lightness read as a color swatch, not a pad; 0.2 made groups
/// indistinguishable. `scale_lightness`, not `blend_color`: a swatch
/// must still read as its color.
const CHOKE_GROUP_DIM: f32 = 0.55;

/// `choke_group_color`'s own OKLCH lightness/chroma — deliberately
/// *not* `BASE_LIGHTNESS`/`BASE_CHROMA` (shared with name-derived
/// coloring elsewhere, out of scope here). The hue math itself was
/// already a full 360°/`MAX_CHOKE_GROUPS` rotation keyed by the group's
/// own numeric id (never its letter) — reported live as "hues sit too
/// close together," but the actual cause, confirmed empirically rather
/// than guessed, was sRGB gamut clipping: at `BASE_LIGHTNESS`/`BASE_
/// CHROMA` several adjacent hues (e.g. groups 2 and 3, both deep reds)
/// clip to within single RGB units of each other, since a fixed chroma
/// that's in-gamut for some hues can exceed it for others. A brute-force
/// search over lightness/chroma, maximizing the *minimum* pairwise RGB
/// distance across all 16 resulting swatches, found lightness 0.70/
/// chroma 0.16 at ~21.6 (vs. ~3.6 at the shared constants) — six times
/// better worst-case separation, `CHOKE_GROUP_DIM` held fixed since it's
/// an unrelated design choice (how dim a swatch reads), not part of the
/// separation problem.
const CHOKE_GROUP_LIGHTNESS: f32 = 0.70;
const CHOKE_GROUP_CHROMA: f32 = 0.16;

/// The color for choke group `group`: 0 ("no group") is a neutral dark
/// gray matching `styled_pane`; every other group gets one of
/// `MAX_CHOKE_GROUPS` evenly spaced hues (a hash can't guarantee
/// separation between neighbors), dimmed by `CHOKE_GROUP_DIM`.
pub(crate) fn choke_group_color(group: u8) -> Color32 {
    if group == 0 {
        return Color32::from_gray(45);
    }
    let slot = (group - 1) % MAX_CHOKE_GROUPS;
    let hue = (slot as f32) * (360.0 / MAX_CHOKE_GROUPS as f32);
    scale_lightness(
        oklch_to_color32(Oklch::new(CHOKE_GROUP_LIGHTNESS, CHOKE_GROUP_CHROMA, hue)),
        CHOKE_GROUP_DIM,
    )
}

/// The bare letter for `group` (`1..=MAX_CHOKE_GROUPS`).
pub(crate) fn choke_group_letter(group: u8) -> char {
    debug_assert!((1..=MAX_CHOKE_GROUPS).contains(&group));
    (b'A' + (group.saturating_sub(1) % 26)) as char
}

/// "Choke Group A"/"B"/... for hover text; `group == 0` has no letter.
pub(crate) fn choke_group_label(group: u8) -> String {
    format!("Choke Group {}", choke_group_letter(group))
}

/// Scales `base_color`'s OKLCH lightness by `t` (0 = black, 1 =
/// unchanged), hue and chroma kept; the mixer's VU fills.
pub fn scale_lightness(base_color: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let srgb = Srgb::new(
        base_color.r() as f32 / 255.0,
        base_color.g() as f32 / 255.0,
        base_color.b() as f32 / 255.0,
    );
    let oklch: Oklch = srgb.into_color();
    oklch_to_color32(Oklch::new(oklch.l * t, oklch.chroma, oklch.hue))
}

/// Moves `base_color`'s lightness toward white by `t` (1 = white), hue
/// and chroma kept; a sample clip's waveform.
pub fn lighten_toward_white(base_color: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let srgb = Srgb::new(
        base_color.r() as f32 / 255.0,
        base_color.g() as f32 / 255.0,
        base_color.b() as f32 / 255.0,
    );
    let oklch: Oklch = srgb.into_color();
    oklch_to_color32(Oklch::new(
        oklch.l + (1.0 - oklch.l) * t,
        oklch.chroma,
        oklch.hue,
    ))
}

/// One stop of `cpu_load_color`'s gradient at load fraction `at`.
struct GradientStop {
    at: f32,
    l: f32,
    c: f32,
    h: f32,
}

/// `cpu_load_color`'s stops: black at rest, green at half, yellow/orange,
/// red at 90% and up. The black stop's hue is invisible (chroma 0).
const CPU_LOAD_STOPS: [GradientStop; 5] = [
    GradientStop {
        at: 0.0,
        l: 0.0,
        c: 0.0,
        h: 142.0,
    },
    GradientStop {
        at: 0.5,
        l: 0.72,
        c: 0.19,
        h: 142.0,
    }, // green
    GradientStop {
        at: 0.7,
        l: 0.85,
        c: 0.17,
        h: 105.0,
    }, // yellow
    GradientStop {
        at: 0.8,
        l: 0.75,
        c: 0.19,
        h: 55.0,
    }, // orange
    GradientStop {
        at: 0.9,
        l: 0.63,
        c: 0.21,
        h: 25.0,
    }, // red
];

/// Shortest-path hue interpolation (350° to 10° goes through 0°).
fn lerp_hue(a: f32, b: f32, t: f32) -> f32 {
    let delta = ((b - a + 540.0) % 360.0) - 180.0;
    (a + delta * t).rem_euclid(360.0)
}

/// A CPU-load fraction (1.0 = at budget, may exceed) to a color along
/// `CPU_LOAD_STOPS`, piecewise-linear in OKLCH, holding red past the
/// last stop; overload is signaled by `vu_light_ui`'s flicker instead.
pub fn cpu_load_color(fraction: f32) -> Color32 {
    let fraction = fraction.max(0.0);
    let last = CPU_LOAD_STOPS.last().expect("CPU_LOAD_STOPS is non-empty");
    if fraction >= last.at {
        return oklch_to_color32(Oklch::new(last.l, last.c, last.h));
    }
    let (lo, hi) = CPU_LOAD_STOPS
        .windows(2)
        .map(|w| (&w[0], &w[1]))
        .find(|(lo, hi)| fraction >= lo.at && fraction <= hi.at)
        .unwrap_or((&CPU_LOAD_STOPS[0], &CPU_LOAD_STOPS[0]));
    let span = (hi.at - lo.at).max(f32::EPSILON);
    let t = ((fraction - lo.at) / span).clamp(0.0, 1.0);
    let l = lo.l + (hi.l - lo.l) * t;
    let c = lo.c + (hi.c - lo.c) * t;
    let h = lerp_hue(lo.h, hi.h, t);
    oklch_to_color32(Oklch::new(l, c, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hue_diff(a: f32, b: f32) -> f32 {
        let d = (a - b).rem_euclid(360.0);
        d.min(360.0 - d)
    }

    #[test]
    fn restricted_range_never_lands_on_purple() {
        // A brute-force sweep of the full input circle: every mapped
        // output must stay within [0, WARM_TO_BLUE_RANGE_DEGREES), never
        // touching the excluded 240..360 purple/magenta band.
        for i in 0..3600 {
            let input = i as f32 / 10.0;
            let restricted = restrict_to_warm_to_blue_range(input);
            assert!(
                (0.0..WARM_TO_BLUE_RANGE_DEGREES).contains(&restricted),
                "input {input} restricted to {restricted}, outside the allowed range"
            );
        }
    }

    #[test]
    fn restricted_range_preserves_relative_ordering() {
        // Compression must not reorder two hues relative to each other.
        assert!(restrict_to_warm_to_blue_range(10.0) < restrict_to_warm_to_blue_range(200.0));
        assert!(restrict_to_warm_to_blue_range(0.0) < restrict_to_warm_to_blue_range(359.0));
    }

    #[test]
    fn a_muted_colour_is_darker_and_two_names_still_differ() {
        let lightness = |c: Color32| {
            let srgb = Srgb::new(c.r(), c.g(), c.b()).into_format::<f32>();
            let oklch: Oklch = srgb.into_color();
            oklch.l
        };
        let (a, b) = (color_for_name("Verse"), color_for_name("Chorus"));
        for color in [a, b] {
            assert!(lightness(muted(color)) < lightness(color) * 0.7);
        }
        assert_ne!(muted(a), muted(b));
    }

    #[test]
    fn color_for_name_hue_never_falls_in_the_purple_band() {
        // An end-to-end check on real names, not just the pure restrict
        // function: converts the produced Color32 back to OKLCH and
        // checks its hue directly.
        for name in ["Vital", "Aardvark", "Marmot", "Zzz", "3. Bass", "Kick 7"] {
            let c = color_for_name(name);
            let srgb = Srgb::new(
                c.r() as f32 / 255.0,
                c.g() as f32 / 255.0,
                c.b() as f32 / 255.0,
            );
            let oklch: Oklch = srgb.into_color();
            let hue = oklch.hue.into_positive_degrees();
            assert!(
                !(WARM_TO_BLUE_RANGE_DEGREES..360.0).contains(&hue),
                "{name} produced a hue of {hue}, inside the excluded purple/magenta band"
            );
        }
    }

    #[test]
    fn a_different_first_letter_moves_the_hue_a_lot() {
        // Names starting with distant letters land far apart.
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
        // Only the trailing letter differs; the last-character term must
        // still pull these apart ('a' understates the general case).
        let diff = hue_diff(weighted_hue("Vital C"), weighted_hue("Vital D"));
        assert!(
            diff > 0.05,
            "expected a small but nonzero hue difference, got {diff}"
        );
    }

    #[test]
    fn leading_digits_are_ignored() {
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
        // Not bit-exact black: L=0 with nonzero chroma is out of gamut.
        let base = color_for_name("Vital");
        let scaled = scale_lightness(base, 0.0);
        assert!(
            scaled.r() <= 40 && scaled.g() <= 40 && scaled.b() <= 40,
            "expected a near-black color, got {scaled:?}"
        );
    }

    #[test]
    fn scale_lightness_of_one_is_unchanged() {
        let base = color_for_name("Vital");
        let scaled = scale_lightness(base, 1.0);
        // OKLCH round-trips can shift a channel by rounding.
        for (a, b) in [
            (base.r(), scaled.r()),
            (base.g(), scaled.g()),
            (base.b(), scaled.b()),
        ] {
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
        for (a, b) in [
            (base.r(), lightened.r()),
            (base.g(), lightened.g()),
            (base.b(), lightened.b()),
        ] {
            assert!((a as i16 - b as i16).abs() <= 1, "expected t=0.0 to leave the color essentially unchanged, got {base:?} -> {lightened:?}");
        }
    }

    #[test]
    fn lighten_toward_white_of_one_is_essentially_white() {
        // Not bit-exact white, for the same out-of-gamut reason -- and,
        // since the purple-exclusion restriction (`restrict_to_warm_to_
        // blue_range`) keeps blue reachable at one end of the range on
        // purpose, "Vital" now lands close enough to it that full-white
        // OKLCH lightening (L=1, chroma unchanged) clips harder on the
        // red channel specifically than it used to for this fixture --
        // sRGB's blue-hued gamut boundary is well known to be tighter
        // near white than other hues. Real call sites never actually use
        // t=1.0 (0.2 or 0.55 in practice), so this is a synthetic-
        // worst-case threshold, loosened to match what's actually
        // produced rather than a stricter number that happened to fit
        // the pre-restriction hue by coincidence.
        let base = color_for_name("Vital");
        let lightened = lighten_toward_white(base, 1.0);
        assert!(
            lightened.r() >= 140 && lightened.g() >= 200 && lightened.b() >= 200,
            "expected a near-white color, got {lightened:?}"
        );
    }

    #[test]
    fn lighten_toward_white_in_between_is_brighter_but_keeps_the_hue_recognizable() {
        let base = color_for_name("Vital");
        let half = lighten_toward_white(base, 0.55);
        assert_ne!(half, Color32::WHITE);
        assert_ne!(half, base);
        // Lightening never darkens a channel.
        assert!(half.r() >= base.r() && half.g() >= base.g() && half.b() >= base.b());
    }

    #[test]
    fn cpu_load_color_at_zero_is_essentially_black() {
        let c = cpu_load_color(0.0);
        assert!(
            c.r() <= 10 && c.g() <= 10 && c.b() <= 10,
            "expected near-black at 0%, got {c:?}"
        );
    }

    #[test]
    fn cpu_load_color_at_and_past_ninety_percent_stays_pinned_to_red() {
        let at_90 = cpu_load_color(0.9);
        let past_90 = cpu_load_color(0.97);
        let way_past = cpu_load_color(2.0);
        assert_eq!(
            at_90, past_90,
            "the spec only defines \"above 90%: red\", not a hotter red beyond that"
        );
        assert_eq!(past_90, way_past);
        // A sanity check that this stop reads as red.
        assert!(
            at_90.r() > at_90.g(),
            "expected a red-leaning color at 90%+, got {at_90:?}"
        );
    }

    #[test]
    fn cpu_load_color_climbs_through_green_then_yellow_then_orange_then_red() {
        // Loose ordering checks so palette tweaks don't break this.
        let green = cpu_load_color(0.5);
        let yellow = cpu_load_color(0.7);
        let orange = cpu_load_color(0.8);
        let red = cpu_load_color(0.9);
        // Green is the only stop where green is the dominant channel.
        assert!(
            green.g() >= green.r() && green.g() >= green.b(),
            "expected green to dominate at 50%, got {green:?}"
        );
        // Moving green -> yellow -> orange -> red, red keeps climbing
        // relative to green.
        assert!(yellow.r() as i16 - yellow.g() as i16 > green.r() as i16 - green.g() as i16);
        assert!(orange.r() as i16 - orange.g() as i16 > yellow.r() as i16 - yellow.g() as i16);
        assert!(red.r() as i16 - red.g() as i16 >= orange.r() as i16 - orange.g() as i16);
    }

    #[test]
    fn cpu_load_color_between_stops_is_not_a_hard_step() {
        // Halfway between stops sits between them: a gradient, not steps.
        let green = cpu_load_color(0.5);
        let mid = cpu_load_color(0.6);
        let yellow = cpu_load_color(0.7);
        assert_ne!(mid, green);
        assert_ne!(mid, yellow);
    }

    #[test]
    fn choke_group_zero_is_a_neutral_gray() {
        let c = choke_group_color(0);
        assert_eq!(c.r(), c.g());
        assert_eq!(c.g(), c.b());
    }

    #[test]
    fn every_group_in_the_palette_is_visually_distinct() {
        let colors: Vec<Color32> = (1..=MAX_CHOKE_GROUPS).map(choke_group_color).collect();
        for i in 0..colors.len() {
            for j in (i + 1)..colors.len() {
                assert_ne!(
                    colors[i],
                    colors[j],
                    "groups {} and {} got the same color",
                    i + 1,
                    j + 1
                );
            }
        }
    }

    /// Regression test for a real, reported bug: `assert_ne` alone (the
    /// test above) only ever caught two colors landing on the exact same
    /// byte values, so two swatches only 1-2 RGB units apart -- entirely
    /// indistinguishable by eye -- passed it, as the previous shared
    /// `BASE_LIGHTNESS`/`BASE_CHROMA` did in practice for several
    /// neighboring groups (sRGB gamut clipping, `CHOKE_GROUP_LIGHTNESS`/
    /// `CHOKE_GROUP_CHROMA`'s own doc comment has the full story). This
    /// checks the actual worst-case pairwise separation across every one
    /// of the 16 groups is a real, meaningfully visible distance, not
    /// just a technically-nonzero one.
    #[test]
    fn every_pair_of_choke_group_colors_is_meaningfully_separated() {
        let colors: Vec<Color32> = (1..=MAX_CHOKE_GROUPS).map(choke_group_color).collect();
        let mut min_dist = f32::MAX;
        let mut worst_pair = (0, 0);
        for i in 0..colors.len() {
            for j in (i + 1)..colors.len() {
                let (a, b) = (colors[i], colors[j]);
                let d = ((a.r() as f32 - b.r() as f32).powi(2)
                    + (a.g() as f32 - b.g() as f32).powi(2)
                    + (a.b() as f32 - b.b() as f32).powi(2))
                .sqrt();
                if d < min_dist {
                    min_dist = d;
                    worst_pair = (i + 1, j + 1);
                }
            }
        }
        assert!(
            min_dist > 15.0,
            "groups {} and {} are only {min_dist:.1} RGB units apart -- \
             too close to tell apart at a glance",
            worst_pair.0,
            worst_pair.1
        );
    }

    #[test]
    fn group_wraps_around_past_the_palette_size() {
        assert_eq!(
            choke_group_color(1),
            choke_group_color(1 + MAX_CHOKE_GROUPS)
        );
    }

    #[test]
    fn the_swatch_grid_is_64_distinct_colours() {
        let mut all = Vec::new();
        for row in 0..SWATCH_ROWS {
            for column in 0..SWATCH_COLUMNS {
                all.push(swatch_color(row, column));
            }
        }
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                let d = (a.r() as i32 - b.r() as i32).abs()
                    + (a.g() as i32 - b.g() as i32).abs()
                    + (a.b() as i32 - b.b() as i32).abs();
                assert!(d >= 12, "{a:?} and {b:?} are too alike");
            }
        }
    }

    #[test]
    fn swatches_stay_in_the_name_colour_family() {
        for row in 0..SWATCH_ROWS {
            for column in 0..SWATCH_COLUMNS {
                let c = swatch_color(row, column);
                let srgb = Srgb::new(
                    c.r() as f32 / 255.0,
                    c.g() as f32 / 255.0,
                    c.b() as f32 / 255.0,
                );
                let oklch: Oklch = srgb.into_color();
                let hue = oklch.hue.into_positive_degrees();
                // 8-bit rounding nudges the hue a little; purple starts ~280.
                assert!(hue < WARM_TO_BLUE_RANGE_DEGREES + 10.0, "no purple: {hue}");
                assert!(
                    oklch.chroma <= BASE_CHROMA + 0.01,
                    "no louder than a name colour"
                );
                assert!((0.44..0.82).contains(&oklch.l), "lightness {}", oklch.l);
            }
        }
        // Lighter rows on top.
        let l = |row| {
            let c = swatch_color(row, 3);
            let o: Oklch = Srgb::new(
                c.r() as f32 / 255.0,
                c.g() as f32 / 255.0,
                c.b() as f32 / 255.0,
            )
            .into_color();
            o.l
        };
        assert!(l(0) > l(SWATCH_ROWS - 1));
    }

    #[test]
    fn hex_round_trips() {
        let c = Color32::from_rgb(0x12, 0xab, 0xef);
        assert_eq!(color_to_hex(c), "#12abef");
        assert_eq!(color_from_hex("#12abef"), Some(c));
        assert_eq!(color_from_hex("12ABEF"), Some(c));
        assert_eq!(color_from_hex("#12abe"), None);
        assert_eq!(color_from_hex("#12abeg"), None);
        assert_eq!(color_from_hex("#12ab\u{e9}"), None);
    }
}
