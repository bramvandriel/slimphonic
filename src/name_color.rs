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

/// The color for `name` — same OKLCH lightness/chroma as every other
/// name's color, hue picked from `weighted_hue`.
pub fn color_for_name(name: &str) -> Color32 {
    let hue = weighted_hue(name);
    oklch_to_color32(Oklch::new(BASE_LIGHTNESS, BASE_CHROMA, hue))
}

/// How many choke groups a drum kit pad can be assigned to — one per
/// letter, `A..=P` (`choke_group_label`) — and how many distinct hues
/// `choke_group_color` hands out before wrapping. Matches
/// `plugins/slimphony_drumkit`'s own `MAX_CHOKE_GROUP` and `PAD_COUNT`
/// (16 pads, so a kit could in principle give every pad its own group
/// letter) — genuinely generous next to a real kit's actual needs
/// (hats, toms, congas, ...), but the letter-naming scheme this backs
/// only reads cleanly through `Z` anyway, and 16 keeps the two numbers
/// aligned rather than being an arbitrary second constant.
pub(crate) const MAX_CHOKE_GROUPS: u8 = 16;

/// How far `choke_group_color` dims a group's own hue, via `scale_
/// lightness` (`0.0` = black, `1.0` = unchanged) — the user's own
/// explicit call: full `BASE_LIGHTNESS` read as too bright/loud once
/// applied to a whole drum pad (`ui/drumkit_ui.rs::draw_pad`'s pad-grid
/// tiles), less like a drum machine pad and more like a color swatch.
/// Deliberately `scale_lightness` (dims the hue itself, hue/chroma
/// unchanged) rather than the track-row selection highlight's own
/// `blend_color` toward the panel background (`ui/tracks.rs`) — that
/// mechanism is for a barely-visible background *wash*, not for toning
/// down a swatch that still needs to read as clearly-that-color next to
/// its neighbors. `0.2` (the first value tried) went too far the other
/// way — the user's own next report: different groups' pads "all look
/// the same" at that lightness, since OKLC hue/chroma both get harder
/// to tell apart as `L` drops toward the extreme. `0.55` keeps the
/// "dimmer, less loud than a full-brightness swatch" goal from the
/// first request while staying well clear of that low-lightness
/// hue-confusion zone.
const CHOKE_GROUP_DIM: f32 = 0.55;

/// The color for choke group `group` on a drum-kit pad
/// (`plugins/slimphony_drumkit`'s own `ui/drumkit_ui.rs`) — `0` ("no
/// group", this format's own convention for "this pad doesn't choke
/// anything") is a plain neutral dark gray, matching `styled_pane`'s
/// own "colorless" panel-background tone (`ui/widgets.rs`) so an
/// ungrouped pad visually recedes; every other group gets one of
/// `MAX_CHOKE_GROUPS` *evenly spaced* hues (not `color_for_
/// name`'s hash-derived kind) — a small numbered set like this needs
/// guaranteed visual separation between neighbors, which a hash can't
/// promise (two arbitrary strings can hash to adjacent hues; two
/// consecutive small integers here never will) — dimmed by
/// `CHOKE_GROUP_DIM` (see its own doc comment). This is the whole
/// mechanism behind the feature: every pad sharing a choke group reads
/// as "the same color" at a glance, with no group id lookup needed.
pub(crate) fn choke_group_color(group: u8) -> Color32 {
    if group == 0 {
        return Color32::from_gray(45);
    }
    let slot = (group - 1) % MAX_CHOKE_GROUPS;
    let hue = (slot as f32) * (360.0 / MAX_CHOKE_GROUPS as f32);
    scale_lightness(
        oklch_to_color32(Oklch::new(BASE_LIGHTNESS, BASE_CHROMA, hue)),
        CHOKE_GROUP_DIM,
    )
}

/// Just the bare letter (`A`/`B`/.../`P`) for `group`
/// (`1..=MAX_CHOKE_GROUPS`) — what the small choke-group square buttons
/// (`ui/drumkit_ui.rs::choke_group_button`) show; `choke_group_label`
/// spells the same letter out in full for hover text.
pub(crate) fn choke_group_letter(group: u8) -> char {
    debug_assert!((1..=MAX_CHOKE_GROUPS).contains(&group));
    (b'A' + (group.saturating_sub(1) % 26)) as char
}

/// `"Choke Group A"`/`"B"`/... for `group` — the full-word form of
/// [`choke_group_letter`], used as hover text next to the button's own
/// bare-letter square (paired with `choke_group_color(group)`'s color
/// so a group reads as both a color and a name). `group == 0` ("no
/// group") has no letter; callers handle that case themselves (a plain
/// "None" option).
pub(crate) fn choke_group_label(group: u8) -> String {
    format!("Choke Group {}", choke_group_letter(group))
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
    let srgb = Srgb::new(
        base_color.r() as f32 / 255.0,
        base_color.g() as f32 / 255.0,
        base_color.b() as f32 / 255.0,
    );
    let oklch: Oklch = srgb.into_color();
    oklch_to_color32(Oklch::new(oklch.l * t, oklch.chroma, oklch.hue))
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

/// One control point in `cpu_load_color`'s gradient: `at` is the CPU-load
/// fraction (`0.0..=1.0`) this color is reached at, `l`/`c`/`h` its OKLCH
/// lightness/chroma/hue.
struct GradientStop {
    at: f32,
    l: f32,
    c: f32,
    h: f32,
}

/// `cpu_load_color`'s stops, in increasing `at` order — directly from the
/// plan's own spec (`plans/C.AudioQual.md`, "CPU Load"): black at rest,
/// green at half load, climbing through yellow/orange to red at 90% and
/// up. Lightness/chroma picked so each stop reads clearly as its named
/// color while staying roughly as vivid as this module's other OKLCH
/// colors (`BASE_CHROMA` above); the black stop's own hue is never
/// visible (its chroma is `0.0`) so it just reuses green's.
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

/// Shortest-path interpolation between two hues in degrees (e.g. 350° to
/// 10° moves through 0°, a 20° step, not the long way around through
/// 180°) — plain linear lerp on the raw numbers would take that long way
/// whenever the pair straddles the 0/360 wrap.
fn lerp_hue(a: f32, b: f32, t: f32) -> f32 {
    let delta = ((b - a + 540.0) % 360.0) - 180.0;
    (a + delta * t).rem_euclid(360.0)
}

/// Maps a CPU-load fraction (`0.0` = idle, `1.0` = at budget, free to run
/// past `1.0` for an overloaded block) to a color along `CPU_LOAD_STOPS`
/// — piecewise-linear in OKLCH lightness/chroma/hue between whichever two
/// stops `fraction` falls between. Holds steady at the last stop's color
/// (red) for anything at or past its `at` — the spec only defines
/// "above 90%: red", not a hotter red beyond that; the separate white
/// flicker overlay (`widgets::vu_light_ui`'s `overloaded` flag) is what
/// signals "at or past 100%", not a color change here.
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
        assert!(
            diff > 0.05,
            "expected a small but nonzero hue difference, got {diff}"
        );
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
        assert!(
            scaled.r() <= 40 && scaled.g() <= 40 && scaled.b() <= 40,
            "expected a near-black color, got {scaled:?}"
        );
    }

    #[test]
    fn scale_lightness_of_one_is_unchanged() {
        let base = color_for_name("Vital");
        let scaled = scale_lightness(base, 1.0);
        // Round-tripping through OKLCH can shift a channel by a hair of
        // rounding error — allow a tiny tolerance rather than demanding
        // bit-for-bit equality.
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
        // Not bit-for-bit pure white: L=1 with nonzero chroma is
        // technically out-of-gamut, so the OKLCH round-trip back to
        // sRGB can leave one channel short of 255 — same "essentially,
        // not exactly" caveat as `scale_lightness_of_zero_is_
        // essentially_black`, just at the opposite end.
        let base = color_for_name("Vital");
        let lightened = lighten_toward_white(base, 1.0);
        assert!(
            lightened.r() >= 200 && lightened.g() >= 200 && lightened.b() >= 200,
            "expected a near-white color, got {lightened:?}"
        );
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

    #[test]
    fn cpu_load_color_at_zero_is_essentially_black() {
        let c = cpu_load_color(0.0);
        assert!(
            c.r() <= 10 && c.g() <= 10 && c.b() <= 10,
            "expected near-black at 0%, got {c:?}"
        );
    }

    #[test]
    fn cpu_load_color_is_deterministic() {
        assert_eq!(cpu_load_color(0.65), cpu_load_color(0.65));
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
        // Green channel should be the minority contributor for a red —
        // just a sanity check that this stop really reads as "red-ish",
        // not a precise colorimetric claim.
        assert!(
            at_90.r() > at_90.g(),
            "expected a red-leaning color at 90%+, got {at_90:?}"
        );
    }

    #[test]
    fn cpu_load_color_climbs_through_green_then_yellow_then_orange_then_red() {
        // Loose ordering checks rather than exact RGB values — each
        // named stop should be recognizably closer to its own hue family
        // than its neighbors are, without pinning down exact numbers
        // that would make this test brittle against small palette tweaks.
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
        // Halfway between the green (50%) and yellow (70%) stops should
        // sit visibly between the two, not jump straight to one or the
        // other -- confirms the interpolation is actually gradient, not
        // a step function despite the discrete `CPU_LOAD_STOPS` table.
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

    #[test]
    fn same_group_always_gives_the_same_color() {
        assert_eq!(choke_group_color(3), choke_group_color(3));
    }

    #[test]
    fn group_wraps_around_past_the_palette_size() {
        assert_eq!(
            choke_group_color(1),
            choke_group_color(1 + MAX_CHOKE_GROUPS)
        );
    }
}
