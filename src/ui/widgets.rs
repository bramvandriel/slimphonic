//! Cross-panel widgets built from hand-drawn knobs: the knob primitives
//! themselves (`knob_ui`/`vu_knob_ui`/`nested_knob_ui`/`adaptive_knob_ui`,
//! all funneling into `knob_at_rect`), the `KnobSize`/`KnobFormat` types
//! that parameterize them, and the AHDSR knob cluster every bundled/CLAP
//! instrument editor built from them (`ui/effects_ui.rs`). Isolated here
//! (rather than living in `main.rs`, where they used to) for the same
//! reason `ui/timeline.rs` isolates the timeline/ruler/playhead cluster —
//! a growing pile of self-contained mini-tools deserves its own file
//! rather than diluting the app struct/domain-model file they don't
//! belong in.

use crate::lock::LockIgnorePoison;
use std::sync::Arc;

use eframe::egui;

use crate::effects;
use crate::metering;
use crate::name_color;
use crate::parameters;
use crate::theme;
use crate::ClapInstrumentHandle;
use dynamics_core::{GainComputer, GainMode};

/// Named knob diameters, threaded through every knob widget
/// (`knob_ui`/`vu_knob_ui`/`nested_knob_ui`) in place of a raw pixel
/// size — a call site declares its intent ("this is a secondary knob")
/// rather than deriving a magic fraction of `KNOB_SIZE` by hand.
/// `L` is exactly `KNOB_SIZE`, kept as a separate constant since plenty of
/// non-knob layout math (row/column widths) still reuses that name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum KnobSize {
    S,
    M,
    L,
}

impl KnobSize {
    pub(crate) fn px(self) -> f32 {
        match self {
            KnobSize::S => 14.0,
            KnobSize::M => 20.0,
            KnobSize::L => crate::KNOB_SIZE,
        }
    }
}

/// How a knob's value is displayed (in the live drag/scroll popup and the
/// right-click manual-entry box) and parsed back from typed text — every
/// knob in the app is one of these two:
/// - `Percent`: the common case (volume, pan, sustain, tension, level —
///   whatever "most often a percentage" covers). `hundred_percent_at` is
///   whatever raw stored value counts as 100%: a volume/pan knob is
///   already stored directly in percent-like units (0..120, 0..100) so
///   that's `100.0`; a CLAP plugin param stored `0.0..=1.0` (Sustain,
///   Tension, oscillator Level) uses its own `max` (`1.0`) instead. The
///   displayed number is always `value / hundred_percent_at * 100`, and
///   typed input is the inverse of that, clamped to `[min, max]`.
/// - `SecondsFromMs`: Attack/Hold/Decay/Release specifically — these are
///   stored in the plugin's own native milliseconds, displayed/typed in
///   seconds (`value / 1000.0`, three decimal places).
/// - `Raw`: the value *is* already the unit a musician thinks in —
///   semitones, cents, Hz — so it's shown (and typed back) completely
///   unscaled, just rounded to `decimals` places with `suffix` appended
///   (e.g. `Raw { decimals: 0, suffix: " st" }` for Coarse Tune). Added
///   for TriadicSynth's own panel (`triadic_synth_ui`), whose Coarse/Fine/Cutoff/
///   LFO Rate knobs would read as meaningless percentages otherwise.
#[derive(Clone, Copy)]
pub(crate) enum KnobFormat {
    Percent {
        hundred_percent_at: f32,
    },
    SecondsFromMs,
    Raw {
        decimals: usize,
        suffix: &'static str,
    },
    /// A stepped knob whose whole-number positions each name a musical
    /// note division ("1/8", "1/4.", "1/16T", ...) rather than reading
    /// as a bare step index — pulled out as its own `KnobFormat`
    /// variant (not special-cased in one call site) since a tempo-
    /// synced knob showing raw index numbers while dragging is common
    /// enough across plugins (the Delay's own Sync-mode Time knob is
    /// the first user — see `delay_ui::time_knob` — but an LFO rate or
    /// a reverb pre-delay could easily want the same thing later)
    /// that it's worth being generic over the label table rather than
    /// hand-rolled once more elsewhere. `display` looks the rounded
    /// value up in the given table (clamped to its bounds); `editable`/
    /// `parse` fall back to a plain step number — typing an exact
    /// division name back in isn't supported, only dragging shows one.
    NoteDivision(&'static [&'static str]),
}

/// Shorthand for every host-native volume/pan-style knob (track input,
/// mixer output, Master volume/pan) — all already stored directly in
/// percent-like units where 100.0 means unity/center, so this is what
/// every one of them passes as its own `KnobFormat`.
pub(crate) const HOST_PERCENT_FORMAT: KnobFormat = KnobFormat::Percent {
    hundred_percent_at: 100.0,
};

impl KnobFormat {
    /// The live/drag popup's text, unit suffix included.
    pub(crate) fn display(self, value: f32) -> String {
        match self {
            KnobFormat::Percent { hundred_percent_at } => {
                format!("{:.0}%", percent_of(value, hundred_percent_at))
            }
            KnobFormat::SecondsFromMs => format!("{:.3}s", value / 1000.0),
            KnobFormat::Raw { decimals, suffix } => format!("{value:.decimals$}{suffix}"),
            KnobFormat::NoteDivision(labels) => note_division_label(labels, value).to_string(),
        }
    }

    /// The manual-entry box's initial text — same number as `display`,
    /// no unit suffix (the user types a bare number back).
    fn editable(self, value: f32) -> String {
        match self {
            KnobFormat::Percent { hundred_percent_at } => {
                format!("{:.0}", percent_of(value, hundred_percent_at))
            }
            KnobFormat::SecondsFromMs => format!("{:.3}", value / 1000.0),
            KnobFormat::Raw { decimals, .. } => format!("{value:.decimals$}"),
            // Typing an exact division name back in isn't supported —
            // manual entry falls back to the plain step number.
            KnobFormat::NoteDivision(_) => format!("{value:.0}"),
        }
    }

    /// Parses manually-typed text (already in this format's own display
    /// unit) back into the knob's raw stored value, clamped to
    /// `[min, max]`. Never errors outward for a wild or out-of-range
    /// number (e.g. typing "1044" against a 0..100 knob) — it's just
    /// clamped silently, same as a drag past either end already is.
    /// Unparsable text (`None`) leaves the value untouched.
    fn parse(self, text: &str, min: f32, max: f32) -> Option<f32> {
        let typed: f32 = text.trim().parse().ok()?;
        let raw = match self {
            KnobFormat::Percent { hundred_percent_at } => typed / 100.0 * hundred_percent_at,
            KnobFormat::SecondsFromMs => typed * 1000.0,
            KnobFormat::Raw { .. } | KnobFormat::NoteDivision(_) => typed,
        };
        Some(raw.clamp(min, max))
    }
}

/// Rounds `value` to the nearest whole step and looks it up in `labels`,
/// clamped to the table's own bounds (an out-of-range value — shouldn't
/// happen if the knob's own `min`/`max` already match the table, but a
/// drag can briefly overshoot mid-frame — lands on the nearest real
/// entry instead of panicking). Pulled out of `KnobFormat::display` so
/// it has its own direct unit test, same reasoning as this module's
/// other pure-logic-extracted-from-drawing helpers.
fn note_division_label(labels: &[&'static str], value: f32) -> &'static str {
    let idx = (value.round() as isize).clamp(0, labels.len() as isize - 1) as usize;
    labels[idx]
}

#[cfg(test)]
mod knob_format_tests {
    use super::*;

    #[test]
    fn volume_style_percent_shows_the_raw_value_directly() {
        // hundred_percent_at = 100.0 (a host volume/pan knob, already
        // stored in percent-like units) -- 120 (max headroom) should
        // read "120%", not get rescaled against some other range.
        let format = HOST_PERCENT_FORMAT;
        assert_eq!(format.display(120.0), "120%");
        assert_eq!(format.display(100.0), "100%");
        assert_eq!(format.display(0.0), "0%");
    }

    #[test]
    fn zero_to_one_style_percent_scales_up_by_a_hundred() {
        // A CLAP param stored 0.0..=1.0 (Sustain, oscillator Level) --
        // its own max (1.0) is what counts as 100%.
        let format = KnobFormat::Percent {
            hundred_percent_at: 1.0,
        };
        assert_eq!(format.display(0.7), "70%");
        assert_eq!(format.display(1.0), "100%");
    }

    #[test]
    fn note_division_shows_the_label_not_the_raw_index() {
        const LABELS: [&str; 13] = [
            "1/1", "1/2.", "1/2", "1/2T", "1/4.", "1/4", "1/4T", "1/8.", "1/8", "1/8T", "1/16.",
            "1/16", "1/16T",
        ];
        let format = KnobFormat::NoteDivision(&LABELS);
        assert_eq!(format.display(0.0), "1/1");
        assert_eq!(format.display(8.0), "1/8");
        assert_eq!(format.display(12.0), "1/16T");
        // Dragging can hand this a fractional in-between value (the
        // knob's own raw position, before Sync-mode snapping) — rounds
        // to the nearest real entry rather than panicking on an
        // out-of-bounds index.
        assert_eq!(format.display(7.6), "1/8");
        assert_eq!(
            format.display(-3.0),
            "1/1",
            "clamps below the table's own start"
        );
        assert_eq!(
            format.display(99.0),
            "1/16T",
            "clamps past the table's own end"
        );
    }

    #[test]
    fn symmetric_tension_range_maps_to_signed_percent() {
        let format = KnobFormat::Percent {
            hundred_percent_at: 1.0,
        };
        assert_eq!(format.display(-0.5), "-50%");
        assert_eq!(format.display(-1.0), "-100%");
    }

    #[test]
    fn raw_shows_the_value_unscaled_with_its_own_suffix() {
        let format = KnobFormat::Raw {
            decimals: 0,
            suffix: " st",
        };
        assert_eq!(format.display(-12.0), "-12 st");
        assert_eq!(format.editable(-12.0), "-12");
        assert_eq!(format.parse("7", -24.0, 24.0), Some(7.0));
        assert_eq!(
            format.parse("999", -24.0, 24.0),
            Some(24.0),
            "still clamps like every other format"
        );
    }

    #[test]
    fn seconds_from_ms_converts_and_keeps_three_decimals() {
        assert_eq!(KnobFormat::SecondsFromMs.display(23000.0), "23.000s");
        assert_eq!(KnobFormat::SecondsFromMs.display(5.0), "0.005s");
        assert_eq!(KnobFormat::SecondsFromMs.editable(150.0), "0.150");
    }

    #[test]
    fn parsing_percent_clamps_out_of_range_input_instead_of_erroring() {
        // A volume knob capped at 120 -- typing something wild like
        // "1044" must not panic/error, just clamp to the real max.
        let format = HOST_PERCENT_FORMAT;
        assert_eq!(format.parse("1044", 0.0, 120.0), Some(120.0));
        assert_eq!(format.parse("-50", 0.0, 120.0), Some(0.0));
        assert_eq!(format.parse("82", 0.0, 120.0), Some(82.0));
    }

    #[test]
    fn parsing_seconds_converts_back_to_milliseconds_and_clamps() {
        assert_eq!(
            KnobFormat::SecondsFromMs.parse("2.50", 0.0, 5000.0),
            Some(2500.0)
        );
        assert_eq!(
            KnobFormat::SecondsFromMs.parse("999", 0.0, 5000.0),
            Some(5000.0)
        );
    }

    #[test]
    fn unparsable_text_returns_none() {
        assert_eq!(HOST_PERCENT_FORMAT.parse("not a number", 0.0, 100.0), None);
        assert_eq!(KnobFormat::SecondsFromMs.parse("", 0.0, 5000.0), None);
    }

    #[test]
    fn a_zero_hundred_percent_reference_does_not_divide_by_zero() {
        let format = KnobFormat::Percent {
            hundred_percent_at: 0.0,
        };
        assert_eq!(format.display(5.0), "0%");
    }
}

fn percent_of(value: f32, hundred_percent_at: f32) -> f32 {
    if hundred_percent_at == 0.0 {
        0.0
    } else {
        value / hundred_percent_at * 100.0
    }
}

/// The AHDSR time knobs' (Attack/Hold/Decay/Release — every knob drawn
/// with `KnobFormat::SecondsFromMs`, exclusively via `draw_adsr_knob_
/// cluster`) own drag/rotation curve: `value = min + (max - min) *
/// t.powf(ADSR_TIME_CURVE_EXPONENT)`, where `t` is the knob's 0..1
/// rotation/drag position. Every other knob format keeps the plain
/// linear `t = (value - min) / (max - min)` mapping — this curve is
/// deliberately scoped to `SecondsFromMs` alone (checked once, in
/// `knob_at_rect`) rather than threaded through as a per-call-site
/// option, since that format is *only* ever used for an AHDSR stage
/// (see `KnobFormat`'s own doc comment), so gating on it automatically
/// covers every current and future plugin's cluster with no extra
/// wiring at the call site.
///
/// **Why a curve at all**: a direct user report on the old plain-linear
/// mapping — "too sensitive around 0 and sometimes stretch for too
/// long" — describes the two faces of the same problem. Linear spends
/// equal knob travel on every equal-sized time step, but musically
/// useful attack/decay/release times are *not* evenly distributed: the
/// difference between 0ms and 50ms is dramatic, the difference between
/// 8s and 8.05s is inaudible. Equal travel-per-millisecond means the
/// first few degrees of rotation already sweep through the entire
/// perceptually-important low end (hence "too sensitive near 0"), while
/// reaching a useful multi-second value burns most of the knob's travel
/// on a range where nothing perceptually changes very fast (hence
/// "stretches too long"). An ease-in power curve fixes both with one
/// mechanism: it compresses the low end (small `t` needs a much bigger
/// nudge to move `value`, i.e. less sensitive near 0) and spreads what
/// travel remains across the rest of the range, all the way out to a
/// deliberately larger `max` (32s for Attack/Decay/Release, 4s for
/// Hold — see each plugin's own param bounds) than the old flat 10s/5s
/// ceilings, without needing yet more of the knob's own travel to reach
/// it.
///
/// **Where the exponent came from**: chosen (not derived) to roughly
/// match a hand-specified reference table (closed/25%/50%/75%/full ==
/// 0s/0.08s/2.0s/10s/32s for Attack/Decay/Release, 0s/0.01s/0.2s/1.3s/4s
/// for Hold's own smaller range) — both tables share the same *shape*
/// once normalized to their own `max` (their 25/50/75% points land
/// within a few percent of the same ratios), which is what makes one
/// shared exponent correct for both rather than a coincidence. A
/// least-squares power-law fit against the three interior points lands
/// at ~4.25; deliberately not force-fit tighter than that — the table
/// was itself a rough target ("roughly align... do not force-fit"), and
/// a single clean exponent generalizes to a plugin whose own Attack/
/// Hold/Decay/Release bounds don't exactly match either table, where a
/// piecewise/multi-parameter fit would not.
const ADSR_TIME_CURVE_EXPONENT: f32 = 4.25;

/// `value` (in `[min, max]`) -> the knob's own 0..1 rotation/drag
/// position, inverting [`ADSR_TIME_CURVE_EXPONENT`]'s curve. See that
/// constant's own doc comment for why this curve exists and how the
/// exponent was picked.
fn adsr_time_to_t(value: f32, min: f32, max: f32) -> f32 {
    if max <= min {
        return 0.0;
    }
    ((value - min) / (max - min))
        .clamp(0.0, 1.0)
        .powf(1.0 / ADSR_TIME_CURVE_EXPONENT)
}

/// The knob's own 0..1 rotation/drag position `t` -> `value` (in
/// `[min, max]`) — see [`ADSR_TIME_CURVE_EXPONENT`]'s own doc comment.
fn adsr_time_from_t(t: f32, min: f32, max: f32) -> f32 {
    min + (max - min) * t.clamp(0.0, 1.0).powf(ADSR_TIME_CURVE_EXPONENT)
}

/// Steps `value` by `frac_delta` (already normalized — a fraction of
/// the knob's own full sweep, positive or negative) for whichever
/// mapping `format` implies: the [`ADSR_TIME_CURVE_EXPONENT`] curve for
/// `SecondsFromMs`, otherwise the plain linear `value += frac_delta *
/// (max - min)` every other knob format already used before this curve
/// existed. Pulled out so `knob_at_rect`'s drag and scroll handling
/// (identical shape, different step size) share one implementation
/// instead of repeating the format match twice.
fn step_knob_value(value: f32, min: f32, max: f32, frac_delta: f32, format: KnobFormat) -> f32 {
    match format {
        KnobFormat::SecondsFromMs => {
            let t = (adsr_time_to_t(value, min, max) + frac_delta).clamp(0.0, 1.0);
            adsr_time_from_t(t, min, max)
        }
        _ => (value + frac_delta * (max - min)).clamp(min, max),
    }
}

#[cfg(test)]
mod adsr_time_curve_tests {
    use super::*;

    // Reference points from the user's own hand-specified table
    // (closed/25%/half/75%/full), checked loosely (`roughly align...
    // do not force-fit` was the explicit brief) — these assert the
    // curve is in the right ballpark and monotonic, not an exact
    // reproduction of the table.
    #[test]
    fn attack_curve_roughly_matches_the_reference_table() {
        let min = 0.0;
        let max = 32_000.0; // 32s, ms
        let at = |t: f32| adsr_time_from_t(t, min, max) / 1000.0;
        assert_eq!(at(0.0), 0.0);
        assert!((at(0.25) - 0.08).abs() < 0.06, "25%: got {}", at(0.25));
        assert!((at(0.5) - 2.0).abs() < 0.5, "50%: got {}", at(0.5));
        assert!((at(0.75) - 10.0).abs() < 1.5, "75%: got {}", at(0.75));
        assert_eq!(at(1.0), 32.0);
    }

    #[test]
    fn hold_curve_roughly_matches_the_reference_table() {
        let min = 0.0;
        let max = 4_000.0; // 4s, ms
        let at = |t: f32| adsr_time_from_t(t, min, max) / 1000.0;
        assert_eq!(at(0.0), 0.0);
        assert!((at(0.25) - 0.01).abs() < 0.01, "25%: got {}", at(0.25));
        assert!((at(0.5) - 0.2).abs() < 0.07, "50%: got {}", at(0.5));
        assert!((at(0.75) - 1.3).abs() < 0.2, "75%: got {}", at(0.75));
        assert_eq!(at(1.0), 4.0);
    }

    #[test]
    fn curve_is_monotonic_and_covers_the_full_range() {
        let min = 0.0;
        let max = 32_000.0;
        let mut prev = -1.0;
        let mut t = 0.0;
        while t <= 1.0 {
            let v = adsr_time_from_t(t, min, max);
            assert!(v >= prev, "curve must never decrease as t increases");
            prev = v;
            t += 0.01;
        }
        assert_eq!(adsr_time_from_t(0.0, min, max), min);
        assert_eq!(adsr_time_from_t(1.0, min, max), max);
    }

    #[test]
    fn to_t_and_from_t_round_trip() {
        let min = 0.0;
        let max = 32_000.0;
        for value in [0.0, 80.0, 2000.0, 10_000.0, 32_000.0] {
            let t = adsr_time_to_t(value, min, max);
            let back = adsr_time_from_t(t, min, max);
            assert!(
                (back - value).abs() < 1.0,
                "round trip drifted: {value} -> t={t} -> {back}"
            );
        }
    }

    #[test]
    fn near_zero_drag_moves_the_value_much_less_than_a_linear_mapping_would() {
        // The whole point of the curve: the same small `t` step near the
        // start of the knob's travel should produce a much smaller value
        // change than it would under the old plain-linear mapping --
        // this is the direct fix for "too sensitive around 0".
        let min = 0.0;
        let max = 32_000.0;
        let linear_at_t = |t: f32| min + (max - min) * t;
        let small_t = 0.05;
        assert!(
            adsr_time_from_t(small_t, min, max) < linear_at_t(small_t) * 0.1,
            "curve should be far below the linear mapping this close to 0"
        );
    }
}

/// A hand-drawn knob widget. Drag or scroll to adjust (showing a small
/// live popup with the current value while doing so); double-click to
/// reset to `default`; right-click to type an exact value. `size` names
/// the knob's diameter — `KnobSize::L` for a normal knob, `S`/`M` for a
/// smaller secondary one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn knob_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    size: KnobSize,
    default: f32,
    format: KnobFormat,
) -> egui::Response {
    let size = size.px();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    knob_at_rect(
        ui,
        rect,
        id,
        value,
        min,
        max,
        default,
        format,
        ui.visuals().extreme_bg_color,
    )
}

/// Picks the largest of `KnobSize::L`/`M`/`S` that fits within
/// `available` points, falling back to `S` even if that alone doesn't
/// fully fit — never refuses to draw a knob, just shrinks as far as it
/// can. Pulled out of `adaptive_knob_ui` as a pure function so the size
/// selection itself can be unit-tested without a live `egui::Ui`.
#[allow(dead_code)] // groundwork for `adaptive_knob_ui` — see its own doc comment
fn pick_knob_size(available: f32) -> KnobSize {
    [KnobSize::L, KnobSize::M, KnobSize::S]
        .into_iter()
        .find(|s| s.px() <= available)
        .unwrap_or(KnobSize::S)
}

/// Like `knob_ui`, but auto-picks its own size (see `pick_knob_size`)
/// from the space actually available in `ui` rather than a caller
/// committing to one fixed `KnobSize` — for a slot whose surrounding
/// room can shrink (a narrowing effect-chain slot, a resized panel)
/// without needing its own bespoke layout logic to react to that. No
/// current call site needs this yet — added now as toolkit groundwork,
/// same as `TrackKind::Sample` — the first consumer is expected to be a
/// future effect-slot or clip-inspector layout that can get visually
/// tight.
#[allow(dead_code)]
pub(crate) fn adaptive_knob_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    default: f32,
    format: KnobFormat,
) -> egui::Response {
    let size = pick_knob_size(ui.available_size().min_elem());
    knob_ui(ui, id, value, min, max, size, default, format)
}

/// How many times per second the clip-warning overlay's *primary* wave
/// switches between visible and transparent — fast enough to read as an
/// alarm rather than a slow pulse. The actual on-screen toggle rate ends
/// up higher and irregular, not a clean multiple of this — see
/// `vu_clip_flicker_on`.
const VU_CLIP_FLICKER_HZ: f64 = 17.0;
/// A second toggle wave, combined with the primary one in
/// `vu_clip_flicker_on`, at a deliberately non-integer ratio to it (so
/// the two never re-synchronize on any short, predictable cycle) — this
/// is what turns a clean metronomic blink into an irregular flicker.
const VU_CLIP_FLICKER_HZ_2: f64 = VU_CLIP_FLICKER_HZ * 1.37;

/// A stable, per-id phase offset in `[0, 1)` for the clip-warning
/// flicker, so different knobs don't all toggle in perfect lockstep —
/// purely a display/dedup concern, so this doesn't need to be a real
/// random number, just spread out and deterministic per id.
///
/// `id.value()` is a near-full-range `u64`; casting that directly to
/// `f64` before extracting a fraction throws away exactly the low-order
/// bits the fraction would depend on (an `f64` mantissa is 52 bits), so
/// two different large ids can silently collapse to the *same* phase.
/// Fibonacci-hashing it first (multiplying by the odd 64-bit constant
/// nearest `2^64/φ`, a standard technique for spreading hash bits) and
/// keeping only the low 53 bits — which convert to `f64` exactly,
/// losslessly — avoids that collapse.
fn vu_clip_flicker_phase(id: egui::Id) -> f64 {
    let mixed = id.value().wrapping_mul(0x9E3779B97F4A7C15);
    let low53 = mixed & ((1u64 << 53) - 1);
    low53 as f64 / (1u64 << 53) as f64
}

/// Whether the clip-warning overlay should be visible at `time` seconds
/// — not a single clean square wave, but two hard on/off waves (`hz` and
/// `hz * 1.37`, both offset by `phase` so different knobs stay out of
/// sync) combined with XOR. Two waves at an incommensurate frequency
/// ratio never realign on a short, predictable cycle, so the combined
/// result reads as an irregular, unstable flicker rather than a
/// metronomic blink — no randomness needed, just a beat pattern between
/// two deterministic waves. Pulled out of `vu_knob_ui` as a pure
/// function so the toggling itself can be unit-tested without a live
/// `egui::Ui`.
fn vu_clip_flicker_on(time: f64, phase: f64, hz: f64) -> bool {
    let primary = ((time * hz + phase).floor() as i64).rem_euclid(2) == 0;
    let secondary = ((time * hz * 1.37 + phase * 1.71).floor() as i64).rem_euclid(2) == 0;
    primary ^ secondary
}

/// Like `knob_ui`, but with a solid VU-meter-style disc painted behind
/// it first when `vu_fill` is `Some` — the mixer's own volume knobs only
/// (see `ui/mixer.rs`), reflecting how loud that track or Master
/// currently is. `None` draws exactly like a plain `knob_ui`.
///
/// `clipping` never changes `vu_fill` itself — the base color always
/// stays the track's own stable hue, only its lightness tracking
/// loudness. Instead, a second circle is superimposed on top: plain
/// white, fully transparent at rest, and while `clipping` is true it
/// flickers irregularly (see `vu_clip_flicker_on`) — not a smooth fade,
/// not even a regular blink — so going over 0dBFS reads as an
/// unmistakable, unstable warning rather than just a different static
/// color.
#[allow(clippy::too_many_arguments)]
pub(crate) fn vu_knob_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    size: KnobSize,
    default: f32,
    format: KnobFormat,
    vu_fill: Option<egui::Color32>,
    clipping: bool,
) -> egui::Response {
    let size = size.px();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let fill = vu_fill.unwrap_or(ui.visuals().extreme_bg_color);
    let response = knob_at_rect(ui, rect, id, value, min, max, default, format, fill);
    if clipping {
        // Painted *after* the knob itself (on top of its ring/indicator,
        // not underneath) — a full-knob white flash is meant to be the
        // loudest thing on screen for a moment, not a subtle background
        // tint peeking out from behind the ring.
        let time = ui.input(|i| i.time);
        if vu_clip_flicker_on(time, vu_clip_flicker_phase(id), VU_CLIP_FLICKER_HZ) {
            ui.painter()
                .circle_filled(rect.center(), size / 2.0, egui::Color32::WHITE);
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(
                1.0 / (VU_CLIP_FLICKER_HZ_2 * 2.0),
            ));
    }
    response
}

/// A bare round "light" — the same filled-disc-plus-white-outline visual
/// `vu_knob_ui` paints behind a knob, pulled out standalone for a meter
/// that has no knob value of its own to turn (the CPU-load light in
/// `ui/top_bar.rs`, next to the oversampling dropdown). No drag/scroll/
/// click handling at all, unlike every other widget in this file — just
/// paint. `fill` is the current color (the caller computes it — e.g.
/// `name_color::cpu_load_color`), `overloaded` drives the same irregular
/// white flicker `vu_knob_ui`'s `clipping` flag does.
pub(crate) fn vu_light_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: KnobSize,
    fill: egui::Color32,
    overloaded: bool,
) -> egui::Response {
    let size = size.px();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let center = rect.center();
    let radius = rect.width() / 2.0 - 1.5;
    let painter = ui.painter();
    painter.circle_filled(center, radius, fill);
    painter.circle_stroke(
        center,
        radius,
        egui::Stroke::new(1.5_f32, egui::Color32::WHITE),
    );
    if overloaded {
        let time = ui.input(|i| i.time);
        if vu_clip_flicker_on(time, vu_clip_flicker_phase(id), VU_CLIP_FLICKER_HZ) {
            ui.painter()
                .circle_filled(center, radius, egui::Color32::WHITE);
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(
                1.0 / (VU_CLIP_FLICKER_HZ_2 * 2.0),
            ));
    }
    response
}

#[cfg(test)]
mod vu_clip_flicker_tests {
    use super::*;

    #[test]
    fn is_deterministic_for_the_same_inputs() {
        let hz = VU_CLIP_FLICKER_HZ;
        for t in [0.0, 0.123, 0.5, 1.777] {
            assert_eq!(
                vu_clip_flicker_on(t, 0.0, hz),
                vu_clip_flicker_on(t, 0.0, hz),
                "the same (time, phase, hz) must always agree with itself"
            );
        }
    }

    #[test]
    fn toggles_more_often_than_the_primary_wave_alone() {
        // Combining two incommensurate waves (see `vu_clip_flicker_on`'s
        // own doc comment) should toggle at *least* as often as either
        // wave alone, not accidentally cancel out into something calmer
        // than the base rate -- sanity check for "flicker faster", not
        // an exact rate assertion (that's what the irregularity is for).
        let hz = VU_CLIP_FLICKER_HZ;
        let window_seconds = 1.0;
        let samples = 4000;
        let mut transitions = 0;
        let mut prev = vu_clip_flicker_on(0.0, 0.0, hz);
        for i in 1..samples {
            let t = window_seconds * i as f64 / samples as f64;
            let cur = vu_clip_flicker_on(t, 0.0, hz);
            if cur != prev {
                transitions += 1;
            }
            prev = cur;
        }
        assert!(
            transitions as f64 > hz,
            "expected more than {hz} transitions/sec from the combined wave, got {transitions}"
        );
    }

    #[test]
    fn is_not_perfectly_periodic_at_the_primary_rate() {
        // A single plain square wave at `hz` repeats identically every
        // 1/hz seconds. The combined wave shouldn't, since the second
        // wave's own (incommensurate) period keeps drifting relative to
        // it -- that drift is exactly what makes the flicker read as
        // irregular rather than a clean metronome.
        let hz = VU_CLIP_FLICKER_HZ;
        let period = 1.0 / hz;
        let reference = vu_clip_flicker_on(0.01, 0.0, hz);
        let differs =
            (1..20).any(|k| vu_clip_flicker_on(0.01 + period * k as f64, 0.0, hz) != reference);
        assert!(differs, "expected the flicker pattern to eventually drift out of sync with the primary wave's own period");
    }

    #[test]
    fn different_phases_disagree_across_a_full_cycle() {
        // The whole point of a per-id phase offset: two knobs clipping
        // at the same moment shouldn't blink in perfect lockstep for
        // the whole cycle -- assert they disagree at *some* point
        // across one full period, not necessarily at every instant (a
        // phase offset doesn't guarantee opposite parity at every single
        // sampled time, only that the two sequences aren't identical).
        let hz = VU_CLIP_FLICKER_HZ;
        let disagreement = (0..24).any(|i| {
            let t = i as f64 / (hz * 2.0);
            vu_clip_flicker_on(t, 0.0, hz) != vu_clip_flicker_on(t, 0.5, hz)
        });
        assert!(disagreement, "a half-cycle phase offset should disagree with zero phase somewhere across a full cycle");
    }

    #[test]
    fn phase_is_deterministic_and_spreads_across_distinct_ids() {
        let p1 = vu_clip_flicker_phase(egui::Id::new(("mixer_vol", 1)));
        let p2 = vu_clip_flicker_phase(egui::Id::new(("mixer_vol", 1)));
        assert_eq!(p1, p2, "the same id must always produce the same phase");

        let p3 = vu_clip_flicker_phase(egui::Id::new(("mixer_vol", 2)));
        assert_ne!(
            p1, p3,
            "different ids should (almost always) land on different phases"
        );
        assert!((0.0..1.0).contains(&p1) && (0.0..1.0).contains(&p3));
    }
}

/// Two knobs drawn concentrically in a single layout slot: an outer one
/// at `outer_size` and a smaller "tension"-style one at `inner_size`
/// centered on top of it. Both are fully independent controls (their own
/// drag/scroll/double-click-to-type) — egui resolves the overlap by
/// giving whichever was interacted-with last (here, the inner one, drawn
/// second) priority wherever the two hit-boxes overlap, so a drag
/// starting inside the inner circle only ever moves `inner_value`, and
/// one starting in the outer ring only ever moves `outer_value`. Keep
/// `inner_size` enough smaller than `outer_size` that there's a real ring
/// of outer-only hit area left — too close together and the outer knob
/// becomes hard to grab.
#[allow(clippy::too_many_arguments)]
fn nested_knob_ui(
    ui: &mut egui::Ui,
    outer_id: egui::Id,
    outer_value: &mut f32,
    outer_min: f32,
    outer_max: f32,
    outer_size: KnobSize,
    outer_default: f32,
    outer_format: KnobFormat,
    inner_id: egui::Id,
    inner_value: &mut f32,
    inner_min: f32,
    inner_max: f32,
    inner_size: KnobSize,
    inner_default: f32,
    inner_format: KnobFormat,
) -> (egui::Response, egui::Response) {
    let outer_size = outer_size.px();
    let inner_size = inner_size.px();
    let fill = ui.visuals().extreme_bg_color;
    let (outer_rect, _) =
        ui.allocate_exact_size(egui::vec2(outer_size, outer_size), egui::Sense::hover());
    let outer_response = knob_at_rect(
        ui,
        outer_rect,
        outer_id,
        outer_value,
        outer_min,
        outer_max,
        outer_default,
        outer_format,
        fill,
    );
    let inner_rect =
        egui::Rect::from_center_size(outer_rect.center(), egui::vec2(inner_size, inner_size));
    let inner_response = knob_at_rect(
        ui,
        inner_rect,
        inner_id,
        inner_value,
        inner_min,
        inner_max,
        inner_default,
        inner_format,
        fill,
    );
    (outer_response, inner_response)
}

/// The interactive/drawing guts of a knob at an already-allocated `rect`
/// — separated from `knob_ui` so `nested_knob_ui` can place two of these
/// at different sizes around the same center without a layout slot each.
///
/// Drag or scroll to adjust `value` (clamped to `[min, max]`), showing a
/// small live popup with the current value (formatted per `format`)
/// right below the knob while doing so — it disappears the moment the
/// drag/scroll interaction ends. Double-click resets `value` to
/// `default`. Right-click opens a small text box (also positioned right
/// below the knob) to type an exact value in the same units `format`
/// displays; Enter confirms (parsed via `format`, silently clamped to
/// `[min, max]` rather than erroring on wild input), Escape (or losing
/// focus without pressing Enter) leaves `value` unchanged. `fill` paints
/// a solid disc behind the ring before anything else — every knob gets
/// one now (previously only some did), so a plain, unfilled knob no
/// longer exists in this app.
#[allow(clippy::too_many_arguments)]
fn knob_at_rect(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    default: f32,
    format: KnobFormat,
    fill: egui::Color32,
) -> egui::Response {
    let mut response = ui.interact(rect, id, egui::Sense::click_and_drag());
    let mut show_value_popup = false;

    if response.dragged() {
        let delta = -response.drag_delta().y;
        *value = step_knob_value(*value, min, max, delta * 0.6 / 100.0, format);
        response.mark_changed();
        show_value_popup = true;
    }

    if response.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            *value = step_knob_value(*value, min, max, scroll * 0.1 / 100.0, format);
            response.mark_changed();
            show_value_popup = true;
        }
    }

    // Double-click resets to the plugin/host's own default rather than
    // opening the manual-entry box (that's now on right-click instead —
    // see the doc comment above).
    if response.double_clicked() {
        *value = default.clamp(min, max);
        response.mark_changed();
    }

    // `response.secondary_clicked()` doesn't reliably fire for a plain
    // `Sense::click_and_drag()` interact in this egui version/setup (the
    // same reason `ui/mixer.rs`'s routing endpoint checks this by hand
    // rather than trusting it) — check the raw pointer event against
    // this widget's own rect instead.
    let right_clicked = ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Secondary))
        && ui
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|p| rect.contains(p));

    let editing_id = id.with("editing");
    let buf_id = id.with("buf");
    if right_clicked {
        ui.memory_mut(|m| {
            m.data.insert_temp(editing_id, true);
            m.data.insert_temp(buf_id, format.editable(*value));
        });
    }

    let editing: bool = ui.memory(|m| m.data.get_temp(editing_id).unwrap_or(false));
    let just_opened = right_clicked;
    if editing {
        let mut buf: String = ui.memory(|m| m.data.get_temp(buf_id).unwrap_or_default());
        let mut close_editing = false;
        egui::Area::new(id.with("edit_area"))
            .fixed_pos(rect.left_bottom() + egui::vec2(0.0, 2.0))
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    let text_response =
                        ui.add(egui::TextEdit::singleline(&mut buf).desired_width(44.0));
                    if just_opened {
                        text_response.request_focus();
                    }
                    let confirmed =
                        text_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if confirmed {
                        if let Some(v) = format.parse(&buf, min, max) {
                            *value = v;
                            response.mark_changed();
                        }
                        close_editing = true;
                    } else if cancelled || (text_response.lost_focus() && !confirmed) {
                        close_editing = true;
                    }
                });
            });
        ui.memory_mut(|m| {
            m.data.insert_temp(buf_id, buf);
            if close_editing {
                m.data.insert_temp(editing_id, false);
            }
        });
    } else if show_value_popup {
        // The live value readout while actively dragging/scrolling —
        // gone the instant that stops (no `editing` state of its own to
        // persist across frames, unlike the manual-entry box above).
        egui::Area::new(id.with("value_popup"))
            .fixed_pos(rect.left_bottom() + egui::vec2(0.0, 2.0))
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    // `Extend` (rather than this `Ui`'s inherited default
                    // wrap mode) forces the label to stay one line and
                    // grow the popup frame to fit it instead — without
                    // it, a value string wider than whatever width this
                    // floating `Area` happened to remember from a
                    // previous, shorter reading wraps to a second line.
                    ui.add(
                        egui::Label::new(format.display(*value))
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                });
            });
    }

    let painter = ui.painter();
    let center = rect.center();
    let radius = rect.width() / 2.0 - 1.5;
    let color = if response.dragged() || editing {
        ui.visuals().widgets.active.fg_stroke.color
    } else if response.hovered() {
        ui.visuals().widgets.hovered.fg_stroke.color
    } else {
        ui.visuals().widgets.inactive.fg_stroke.color
    };

    painter.circle_filled(center, radius, fill);
    painter.circle_stroke(center, radius, egui::Stroke::new(1.5_f32, color));

    // The dial's own painted rotation always reflects the knob's *drag*
    // position `t`, not a plain linear reading of `value` — for
    // `SecondsFromMs` that's `adsr_time_to_t`'s inverse of
    // `ADSR_TIME_CURVE_EXPONENT`'s curve, so the pointer's visual angle
    // matches what dragging it there actually felt like, same as
    // `step_knob_value` above.
    let t = match format {
        KnobFormat::SecondsFromMs => adsr_time_to_t(*value, min, max),
        _ => ((*value - min) / (max - min)).clamp(0.0, 1.0),
    };
    let start_angle = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;
    let angle = start_angle + t * sweep;
    let dir = egui::vec2(angle.cos(), angle.sin());
    painter.line_segment(
        [center, center + dir * radius * 0.85],
        egui::Stroke::new(2.0_f32, color),
    );

    response
}

/// Exact param names the two bundled plugins (and, at this host's own
/// choice, any other CLAP instrument that happens to match) expose for
/// their ADSR — in this order. A plugin whose params include all six of
/// these by exact name gets the nicer 4-knob-plus-tension-pair layout
/// (see `instrument::adsr_controls_ui`, which this mirrors) instead of
/// plain sliders for that part of its control list. This is purely an
/// opt-in convenience this host applies by name-matching — not a CLAP
/// convention of any kind — so a third-party plugin using different
/// names just gets sliders for everything, same as before.
pub(crate) const ADSR_PARAM_NAMES: [&str; 8] = [
    "Attack",
    "Attack Tension",
    "Hold",
    "Decay",
    "Decay Tension",
    "Sustain",
    "Release",
    "Release Tension",
];

/// Which words `draw_adsr_knob_cluster` labels its 5 knob-slots with —
/// `Full` everywhere it's always lived, `Short` added for TriadicSynth's own
/// panel (`triadic_synth_ui`), whose 3 separate envelope-shaped clusters (amp
/// and filter, each already 5 knob-slots wide) don't have room for the
/// full words without crowding a layout this dense.
#[derive(Clone, Copy)]
pub(crate) enum AdsrLabels {
    Full,
    Short,
}

impl AdsrLabels {
    /// Attack/Hold/Decay/Sustain/Release, in that order — never the
    /// tension knobs' own labels, which stay hover-text-only either way
    /// (see `nested_knob_control`).
    fn words(self) -> [&'static str; 5] {
        match self {
            AdsrLabels::Full => ["Attack", "Hold", "Decay", "Sustain", "Release"],
            AdsrLabels::Short => ["Atk", "Hold", "Dec", "Sus", "Rel"],
        }
    }
}

/// Attack, Hold, Decay, Sustain, Release (AHDSR), each its own labeled
/// knob, packed tight (`ADSR_KNOB_SPACING` between slots) rather than
/// `ui.columns`' old equal-width-of-the-whole-container behavior, which
/// stretched 5 knob-sized slots across however wide the panel happened
/// to be — fine for a full-width generic instrument panel, way too wide
/// once TriadicSynth's own dense layout put two of these clusters in
/// content-sized panes. Attack, Decay, and Release each carry a smaller
/// "tension" knob nested right on top of them (shaping that stage's
/// curve), rather than the tension pair sitting off to the side the way
/// it used to. Hold and Sustain have no shape to tension (Hold is a flat
/// plateau at full level, Sustain a flat held level), so they stay plain
/// knobs. Driven by whichever `EffectControl`s `indices` (into
/// `handle.controls`, in `ADSR_PARAM_NAMES` order) point at.
pub(crate) fn draw_adsr_knob_cluster(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    indices: &[usize],
    salt: usize,
    labels: AdsrLabels,
    width_factor: f32,
) {
    const ADSR_KNOB_SPACING: f32 = 3.0;
    let tension_size = KnobSize::S;
    let words = labels.words();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = ADSR_KNOB_SPACING;
        nested_knob_control(
            ui,
            words[0],
            (salt, "atk"),
            &handle.controls[indices[0]],
            "Attack Tension",
            (salt, "atten"),
            &handle.controls[indices[1]],
            tension_size,
            true,
            width_factor,
        );
        labeled_knob_control_sized(
            ui,
            words[1],
            (salt, "hold"),
            &handle.controls[indices[2]],
            KnobSize::L,
            KnobFormat::SecondsFromMs,
            width_factor,
        );
        nested_knob_control(
            ui,
            words[2],
            (salt, "dec"),
            &handle.controls[indices[3]],
            "Decay Tension",
            (salt, "dten"),
            &handle.controls[indices[4]],
            tension_size,
            false,
            width_factor,
        );
        labeled_knob_control_sized(
            ui,
            words[3],
            (salt, "sus"),
            &handle.controls[indices[5]],
            KnobSize::L,
            percent_of_control(&handle.controls[indices[5]]),
            width_factor,
        );
        nested_knob_control(
            ui,
            words[4],
            (salt, "rel"),
            &handle.controls[indices[6]],
            "Release Tension",
            (salt, "rten"),
            &handle.controls[indices[7]],
            tension_size,
            false,
            width_factor,
        );
    });
}

/// `KnobFormat::Percent` referenced to `control`'s own declared max —
/// the right choice for any CLAP plugin param stored `0.0..=1.0` or a
/// symmetric `-1.0..=1.0` (Sustain, Tension, oscillator Level): the
/// param's own max already means "100%". See `KnobFormat`'s own doc
/// comment for why volume/pan-style host knobs use a fixed `100.0`
/// instead of this.
pub(crate) fn percent_of_control(control: &effects::EffectControl) -> KnobFormat {
    KnobFormat::Percent {
        hundred_percent_at: control.max,
    }
}

/// `salt` is anything `egui::Id::new` accepts — most call sites pass a
/// `(usize, &str)` pair (a pointer-derived salt plus a short tag), but
/// `triadic_synth_ui` needs a third element (which oscillator) to keep 3
/// near-identical strips' knobs from colliding, hence the generic bound
/// instead of a fixed tuple shape.
///
/// `width_factor` lets a caller widen the reserved label+knob column
/// past the knob's own diameter (`size.px() * width_factor`) — a bare
/// knob-width column (`width_factor = 1.0`) only fits a label as wide
/// as the knob itself; anything longer needs headroom (the Sampler's
/// own AHDSR cluster, `sampler_ui::SAMPLER_KNOB_WIDTH_FACTOR`, for full
/// words like "Sustain"/"Release"; the Parametric EQ's own band row and
/// Input/Output Gain knobs, `parametric_eq_ui::BAND_KNOB_WIDTH_FACTOR`/
/// `GLOBAL_KNOB_WIDTH_FACTOR`, for the same reason). This must NOT
/// default to some generously-wide value for every caller, though:
/// TriadicSynth's own identical cluster uses short labels ("Sus"/"Rel") that
/// already fit at `1.0`, and widening it anyway — an earlier version of
/// this function did, via a single shared constant — grew TriadicSynth's own
/// headless-measured wrapper window out from under it
/// (`triadic_synth_ui::measure_panel_size` sizes the window to this exact
/// layout pass), which is not something an unrelated caller's own
/// label-width need should ever be able to do to a different panel's
/// window. Pass `1.0` explicitly for a label that's genuinely no wider
/// than the knob.
pub(crate) fn labeled_knob_control_sized(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
    width_factor: f32,
) {
    // `vertical_centered` (== `Layout::top_down(Align::Center)`) needs a
    // cross-axis reference frame to center within, and when it isn't
    // handed one explicitly it defaults to `available_rect_before_wrap`
    // — the *entire* remaining row, if the caller's own width isn't
    // already bounded. egui's placer then "pretends" the column used
    // that whole frame (see `Placer::advance_after_rects`'s own doc
    // comment), which is what silently inflated an unbounded-width
    // pane (TriadicSynth's own Osc cards) out to the full window. Reserving
    // an explicit column first bounds that frame instead of leaving it
    // unbounded — `width_factor` wider than the knob's own diameter
    // (not exactly the knob's width) when a caller's label (e.g.
    // "Sustain", "Release") is wider than the knob itself; sizing the
    // column to the knob alone let neighboring labels visually crowd/
    // overlap even though layout itself never broke.
    let desired = egui::vec2(size.px() * width_factor, ui.available_height());
    ui.allocate_ui_with_layout(desired, egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.label(label);
        let mut v = control.value.get();
        let resp = knob_ui(
            ui,
            egui::Id::new(salt),
            &mut v,
            control.min,
            control.max,
            size,
            control.default,
            format,
        );
        if resp.changed() {
            parameters::record_control_touch(control);
        }
        control.value.set(v);
        // A manual drag wins over automation for as long as it lasts —
        // see `effects::EffectControl::user_controlled`'s own doc
        // comment. `drag_started`/`drag_stopped` (not `dragged`, checked
        // every frame) since this only needs to flip the gate on the two
        // frames that actually matter.
        if resp.drag_started() {
            control.set_user_controlled(true);
        } else if resp.drag_stopped() {
            control.set_user_controlled(false);
        }
    });
}

// ============================================================
// Gradient pane + pill button — `triadic_synth_ui`'s own look, extracted here
// once a second panel (`delay_ui`) wanted the exact same one rather
// than reinventing it. Any dedicated CLAP plugin editor panel that
// wants this "boxes with a barely-visible top-left-lit gradient, plus
// small stepped-value pill buttons" language reaches for these instead
// of a third hand-rolled copy.
// ============================================================

pub(crate) const PANE_MARGIN: f32 = 4.0;
/// Set once, globally, on every pane's own content `Ui` (see
/// [`styled_pane`]) rather than hand-tuned per row/column — `triadic_synth_ui`'s
/// own "everything must have tight, even spacing" convention.
pub(crate) const KNOB_SPACING: f32 = 4.0;
/// Every pill-style button (`pill_button`/`pill_row`) is exactly this
/// wide, so a row of them lines up as equal-width segments regardless
/// of which panel/labels are calling.
pub(crate) const PILL_WIDTH: f32 = 26.0;
pub(crate) const PILL_HEIGHT: f32 = 16.0;
pub(crate) const PILL_SPACING: f32 = 2.0;

/// The shared look for every box in a `triadic_synth_ui`-style panel: a
/// flat fill read from `ui.visuals().widgets.noninteractive` — which,
/// for every call site this function actually has (every bundled
/// plugin's own dedicated panel), is `theme::plugin_visuals()`'s own
/// pane tone (see `ui/effects_ui.rs`'s editor-viewport `ui.scope`), not
/// egui's stock default — in place of the plain `Frame::group` these
/// panels started from (and, later, a hand-built gradient mesh, dropped
/// so this reads as one flat theme-linked surface rather than its own
/// separate decorative treatment). `min_height` (from a row's own
/// tallest pane, if the caller cares about row alignment — pass `0.0`
/// to just size to content) height-matches every box sharing that
/// target; `fixed_width`, when given, forces an exact width rather than
/// sizing to content.
pub(crate) fn styled_pane<R>(
    ui: &mut egui::Ui,
    min_height: f32,
    fixed_width: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Rect, R) {
    let margin = egui::Margin::same(PANE_MARGIN);
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let outer_bounds = ui.available_rect_before_wrap();
    let mut inner_rect = outer_bounds - margin;
    if let Some(w) = fixed_width {
        inner_rect.set_width(w - margin.sum().x);
    }
    inner_rect.set_height((min_height - margin.sum().y).max(0.0));
    let mut content_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
    content_ui.set_min_height(inner_rect.height());
    if let Some(w) = fixed_width {
        content_ui.set_min_width(w - margin.sum().x);
    }
    content_ui.spacing_mut().item_spacing = egui::vec2(KNOB_SPACING, KNOB_SPACING);
    let ret = add_contents(&mut content_ui);
    let mut final_rect = content_ui.min_rect() + margin;
    final_rect.max.y = final_rect.max.y.max(outer_bounds.min.y + min_height);
    if let Some(w) = fixed_width {
        final_rect.max.x = final_rect.min.x + w;
    }

    ui.painter().set(
        bg_idx,
        egui::Shape::rect_filled(final_rect, 2.0, ui.visuals().widgets.noninteractive.bg_fill),
    );
    ui.painter().rect_stroke(
        final_rect,
        2.0,
        egui::Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color),
    );
    ui.allocate_rect(final_rect, egui::Sense::hover());

    (final_rect, ret)
}

/// Pushes `add_contents` down to the floor of whatever vertical space
/// `ui` has left, leaving any unused space *above* it as a gap —
/// `content_height` is the caller's own best estimate of how tall that
/// content will render. Deliberately a plain `ui.add_space` gap ahead
/// of an ordinary top-down child, not `ui.with_layout(Layout::bottom_up(...))`:
/// a `bottom_up` region wrapping a single child measurably over-reports
/// its own height in this egui version — a fixed ~10px more than
/// whatever space it was actually given, confirmed with a headless
/// probe (a 20px budget came back as 30px; a 48px budget came back as
/// 58px), which is exactly what made `triadic_synth_ui`'s own Mod/Envelope
/// panes grow taller than the Osc card they were meant to match.
/// `add_space` sidesteps that mechanism entirely: it only ever reports
/// the space actually used, content overflow included, never
/// manufacturing extra.
pub(crate) fn push_to_floor(
    ui: &mut egui::Ui,
    content_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let gap = (ui.available_height() - content_height - 1.0).max(0.0);
    ui.add_space(gap);
    add_contents(ui);
}

/// One small hand-painted "pill" button — unlike `egui::SelectableLabel`
/// / plain `Button`, this always shows a visible box (border), selected
/// or not, so a row of these reads as a row of buttons rather than
/// plain text. Every call site passes the same width (`PILL_WIDTH`) so
/// a row lines up as equal-width segments.
pub(crate) fn pill_button(ui: &mut egui::Ui, text: &str, selected: bool) -> egui::Response {
    pill_button_sized(ui, text, selected, PILL_WIDTH)
}

/// Same as [`pill_button`], with an explicit width instead of the
/// shared `PILL_WIDTH` — for the rare pill whose own label is too long
/// to fit `PILL_WIDTH` (the Delay's own "Ping-Pong" toggle, which used
/// to go label-less specifically because it didn't fit).
pub(crate) fn pill_button_sized(
    ui: &mut egui::Ui,
    text: &str,
    selected: bool,
    width: f32,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, PILL_HEIGHT), egui::Sense::click());
    let visuals = ui.visuals().clone();
    let bg = if selected {
        visuals.selection.bg_fill
    } else if response.hovered() {
        visuals.widgets.hovered.bg_fill
    } else {
        visuals.extreme_bg_color
    };
    let stroke_color = if selected {
        visuals.selection.stroke.color
    } else {
        visuals.widgets.inactive.fg_stroke.color
    };
    let text_color = if selected {
        visuals.selection.stroke.color
    } else {
        visuals.text_color()
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, bg);
    painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, stroke_color));
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(10.0),
        text_color,
    );
    response
}

/// A row of [`pill_button`]s at `PILL_WIDTH` each with `PILL_SPACING`
/// between them, driving a stepped param whose value is the row index.
pub(crate) fn pill_row(ui: &mut egui::Ui, control: &effects::EffectControl, labels: &[&str]) {
    let current = control.value.get().round() as i32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = PILL_SPACING;
        for (i, label) in labels.iter().enumerate() {
            if pill_button(ui, label, current == i as i32).clicked() {
                parameters::record_control_touch(control);
                control.value.set(i as f32);
            }
        }
    });
}

/// A knob with its label to the left and the knob itself pushed flush
/// against the row's right edge (`Layout::right_to_left`), rather than
/// [`labeled_knob_control`]'s usual label-above-knob stacking — for a
/// panel that wants its knobs reading as "label: value" inline instead
/// of stacked.
pub(crate) fn right_aligned_knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
) {
    ui.horizontal(|ui| {
        // An empty label skips reserving space for one entirely (used
        // when a pane's own title already names the knob, so a second
        // caption next to it would be redundant), so the knob itself
        // doesn't shift from where a labeled knob would sit.
        if !label.is_empty() {
            ui.label(label);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut v = control.value.get();
            let resp = knob_ui(
                ui,
                egui::Id::new(salt),
                &mut v,
                control.min,
                control.max,
                size,
                control.default,
                format,
            );
            if resp.changed() {
                parameters::record_control_touch(control);
            }
            control.value.set(v);
            // See `labeled_knob_control_sized`'s own identical hook for
            // why this exists.
            if resp.drag_started() {
                control.set_user_controlled(true);
            } else if resp.drag_stopped() {
                control.set_user_controlled(false);
            }
            if label.is_empty() {
                resp.on_hover_text("Amount");
            }
        });
    });
}

/// A labeled outer knob with a smaller tension knob nested on top of it
/// (see `nested_knob_ui`) — the ADSR-stage-plus-curve-shape pairing this
/// app's plugins all share. The outer knob is always a time stage
/// (Attack/Decay/Release, stored in ms — `KnobFormat::SecondsFromMs`);
/// the inner tension knob is always `percent_of_control` off its own
/// `-1.0..=1.0` range. `reverse_inner` reflects the tension knob's value
/// around the middle of its own range (`min + max - value`) both on the
/// way in and the way back out — used only for the Attack knob's tension
/// (see its call site), whose scale ran the opposite way the user
/// expected.
#[allow(clippy::too_many_arguments)]
fn nested_knob_control(
    ui: &mut egui::Ui,
    outer_label: &str,
    outer_salt: (usize, &str),
    outer_control: &effects::EffectControl,
    inner_label: &str,
    inner_salt: (usize, &str),
    inner_control: &effects::EffectControl,
    inner_size: KnobSize,
    reverse_inner: bool,
    width_factor: f32,
) {
    // Same width-bounding as `labeled_knob_control_sized` (see its own
    // doc comment) — the outer knob here is always `KnobSize::L`.
    let desired = egui::vec2(KnobSize::L.px() * width_factor, ui.available_height());
    ui.allocate_ui_with_layout(desired, egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.label(outer_label);
        let mut outer_v = outer_control.value.get();
        let mut inner_v = inner_control.value.get();
        if reverse_inner {
            inner_v = inner_control.min + inner_control.max - inner_v;
        }
        let (outer_resp, inner_resp) = nested_knob_ui(
            ui,
            egui::Id::new(outer_salt),
            &mut outer_v,
            outer_control.min,
            outer_control.max,
            KnobSize::L,
            outer_control.default,
            KnobFormat::SecondsFromMs,
            egui::Id::new(inner_salt),
            &mut inner_v,
            inner_control.min,
            inner_control.max,
            inner_size,
            inner_control.default,
            percent_of_control(inner_control),
        );
        if outer_resp.changed() {
            parameters::record_control_touch(outer_control);
        }
        if inner_resp.changed() {
            parameters::record_control_touch(inner_control);
        }
        // See `labeled_knob_control_sized`'s own identical hook for why
        // this exists — done before `on_hover_text` below, which
        // consumes each `Response`.
        if outer_resp.drag_started() {
            outer_control.set_user_controlled(true);
        } else if outer_resp.drag_stopped() {
            outer_control.set_user_controlled(false);
        }
        if inner_resp.drag_started() {
            inner_control.set_user_controlled(true);
        } else if inner_resp.drag_stopped() {
            inner_control.set_user_controlled(false);
        }
        outer_resp.on_hover_text(outer_label);
        inner_resp.on_hover_text(inner_label);
        outer_control.value.set(outer_v);
        inner_control.value.set(if reverse_inner {
            inner_control.min + inner_control.max - inner_v
        } else {
            inner_v
        });
    });
}

// ============================================================
// Waveform view — a peaks-based waveform plot with draggable normalized-
// position markers, first built for the Sampler's own editor
// (`ui/sampler_ui.rs`, `plans/G.BetterSampler.md` phase 5) but kept
// generic and put here rather than in that file specifically so a
// future Recorder panel (that plan's own section 8: "the waveform
// editor component itself... reused") can draw a just-captured take's
// waveform with the same two functions instead of a second
// implementation.
// ============================================================

/// Downsamples `frame_count` frames, read through `read(channel, frame)
/// -> sample` (any channel count — extra channels beyond stereo are
/// averaged in), into `bucket_count` `(min, max)` pairs, one per
/// horizontal pixel column a zoomed-out waveform plot draws as a single
/// vertical bar — the standard technique for showing a whole (possibly
/// multi-million-sample) waveform without rendering every individual
/// sample. Reading through a closure rather than indexing a plain
/// interleaved slice directly is what lets the Sampler's own waveform
/// (`ui/sampler_ui.rs`) bucket an arbitrary *sub-range* of a loaded
/// file (whatever's currently zoomed into) by offsetting the frame
/// index in the closure, and separately lets its "effective/edited"
/// trace read through `sample_asset::SampleAsset::read_edited`
/// (reverse/swap-stereo/DC/normalize already applied) instead of
/// needing a second, materialized buffer just to draw from.
/// `bucket_count == 0` or `frame_count == 0` both return an empty
/// `Vec`.
pub(crate) fn compute_waveform_peaks_with(
    frame_count: usize,
    channels: u16,
    bucket_count: usize,
    read: impl Fn(usize, i64) -> f32,
) -> Vec<(f32, f32)> {
    let channels = channels.max(1) as usize;
    if bucket_count == 0 || frame_count == 0 {
        return Vec::new();
    }
    (0..bucket_count)
        .map(|b| {
            let start = b * frame_count / bucket_count;
            let end = ((b + 1) * frame_count / bucket_count)
                .max(start + 1)
                .min(frame_count);
            let mut lo = 0.0f32;
            let mut hi = 0.0f32;
            for frame in start..end {
                let mut v = 0.0f32;
                for ch in 0..channels {
                    v += read(ch, frame as i64);
                }
                v /= channels as f32;
                lo = lo.min(v);
                hi = hi.max(v);
            }
            (lo, hi)
        })
        .collect()
}

/// Allocates a waveform plot's rect and draws its background/border
/// only — no waveform content. A caller layers one or more
/// [`waveform_peaks_ui`] calls on top of the returned rect (e.g. the
/// Sampler: the original, unedited file as a dim background trace, then
/// its current, edit-applied state on top — see `ui/sampler_ui.rs`),
/// then overlays markers ([`waveform_marker_ui`]) and/or other content
/// (a live playhead, an envelope curve, ...) as needed.
pub(crate) fn waveform_frame_ui(ui: &mut egui::Ui, height: f32) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let visuals = ui.visuals();
    ui.painter()
        .rect_filled(rect, 2.0, visuals.extreme_bg_color);
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0f32, visuals.widgets.noninteractive.bg_stroke.color),
    );
    response
}

/// Draws `peaks` (from [`compute_waveform_peaks_with`]) as a filled
/// min/max bar per bucket, in `color`, into `rect` (from a prior
/// [`waveform_frame_ui`] call) — the layerable half of drawing a
/// waveform, so a caller can stack more than one trace (a dim original
/// behind an edit-applied "effective" one) into the same plot rect.
pub(crate) fn waveform_peaks_ui(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    peaks: &[(f32, f32)],
    color: egui::Color32,
) {
    if peaks.is_empty() {
        return;
    }
    let mid_y = rect.center().y;
    let half_h = rect.height() * 0.5 - 1.0;
    // Each bar's edges come directly from its own fraction of `rect`'s
    // width (`i`/`i+1` out of `peaks.len()`), not a separately-computed-
    // then-clamped `bar_w` added on — clamping a sub-pixel-wide bar up
    // to a 1px minimum (needed whenever there are more peak buckets
    // than available pixels, the common case for a fixed high bucket
    // count in a narrower panel) used to make the *last* bar's right
    // edge drift past `rect.right()`, widening the whole plot past its
    // own pane by however much that per-bar rounding compounded to.
    for (i, &(lo, hi)) in peaks.iter().enumerate() {
        let x0 = rect.left() + i as f32 * rect.width() / peaks.len() as f32;
        let x1 = rect.left() + (i + 1) as f32 * rect.width() / peaks.len() as f32;
        let y_top = mid_y - hi.clamp(-1.0, 1.0) * half_h;
        let y_bot = mid_y - lo.clamp(-1.0, 1.0) * half_h;
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x0, y_top.min(y_bot).min(mid_y)),
                egui::pos2(x1, y_top.max(y_bot).max(mid_y)),
            ),
            0.0,
            color,
        );
    }
}

/// A single vertical line marking a live playhead position (`0.0..=1.0`
/// across `plot_rect`'s width) — read-only, unlike
/// [`waveform_marker_ui`] (no drag handle, nothing for a caller to
/// react to). Reusable by anything with a "where is this currently
/// playing" position to show over a waveform.
pub(crate) fn waveform_playhead_ui(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    position: f32,
    color: egui::Color32,
) {
    let x = plot_rect.left() + position.clamp(0.0, 1.0) * plot_rect.width();
    ui.painter().line_segment(
        [
            egui::pos2(x, plot_rect.top()),
            egui::pos2(x, plot_rect.bottom()),
        ],
        egui::Stroke::new(2.0f32, color),
    );
}

/// One draggable vertical marker line at normalized position `*pos`
/// (`0.0..=1.0` across `plot_rect`'s width) — a small triangular handle
/// at the top, the line spanning the plot's full height, `color`
/// throughout, `label` as both a hover tooltip and (space permitting)
/// text next to the handle. Drags update `*pos` (clamped to
/// `0.0..=1.0`) directly and return whether it actually changed this
/// frame, so a caller can push the new value into whatever it's backed
/// by (a `clap.params` control, a local edit buffer, ...) only when
/// something moved. Used for the Sampler's Loop Start/End; reusable for
/// any other single-point marker over a waveform (a Recorder's trim
/// handles, later).
pub(crate) fn waveform_marker_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    plot_rect: egui::Rect,
    pos: &mut f32,
    color: egui::Color32,
    label: &str,
) -> bool {
    const HANDLE_SIZE: f32 = 8.0;
    let x = plot_rect.left() + pos.clamp(0.0, 1.0) * plot_rect.width();
    let handle_center = egui::pos2(x, plot_rect.top() + HANDLE_SIZE * 0.5);
    let grab_rect = egui::Rect::from_center_size(
        handle_center,
        egui::vec2(HANDLE_SIZE * 2.0, plot_rect.height()),
    );
    let response = ui
        .interact(grab_rect, id, egui::Sense::drag())
        .on_hover_text(label)
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);

    let mut changed = false;
    if response.dragged() {
        let new_x = (x + response.drag_delta().x).clamp(plot_rect.left(), plot_rect.right());
        let new_pos = ((new_x - plot_rect.left()) / plot_rect.width().max(1.0)).clamp(0.0, 1.0);
        if (new_pos - *pos).abs() > f32::EPSILON {
            *pos = new_pos;
            changed = true;
        }
    }

    let painter = ui.painter();
    let stroke_color = if response.hovered() || response.dragged() {
        ui.visuals().strong_text_color()
    } else {
        color
    };
    painter.line_segment(
        [
            egui::pos2(x, plot_rect.top()),
            egui::pos2(x, plot_rect.bottom()),
        ],
        egui::Stroke::new(1.5f32, stroke_color),
    );
    painter.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(x - HANDLE_SIZE * 0.5, plot_rect.top()),
            egui::pos2(x + HANDLE_SIZE * 0.5, plot_rect.top()),
            egui::pos2(x, plot_rect.top() + HANDLE_SIZE),
        ],
        stroke_color,
        egui::Stroke::NONE,
    ));
    changed
}

/// A shaded band between normalized positions `from`/`to` (either
/// order) — the Sampler's loop-crossfade region, drawn once, under the
/// markers/waveform bars. Also reusable for any other "highlight this
/// span of a waveform" need.
pub(crate) fn waveform_region_ui(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    from: f32,
    to: f32,
    color: egui::Color32,
) {
    let (lo, hi) = (from.min(to).clamp(0.0, 1.0), from.max(to).clamp(0.0, 1.0));
    let rect = egui::Rect::from_min_max(
        egui::pos2(plot_rect.left() + lo * plot_rect.width(), plot_rect.top()),
        egui::pos2(
            plot_rect.left() + hi * plot_rect.width(),
            plot_rect.bottom(),
        ),
    );
    ui.painter().rect_filled(rect, 0.0, color);
}

/// A dark-to-red "hot" colormap — `t` is `0.0..=1.0`, already normalized
/// against whatever dB axis the caller is plotting. Originally the
/// Parametric EQ's own Heatmap display mode (`ui/parametric_eq_ui.rs`);
/// pulled out here once the Recorder's own static spectrogram needed
/// the identical color mapping for a different kind of time/frequency
/// grid (a whole-take STFT instead of a live scrolling one).
pub(crate) fn heat_color(t: f32) -> egui::Color32 {
    const STOPS: [(f32, egui::Color32); 5] = [
        (0.0, egui::Color32::from_rgb(12, 14, 26)),
        (0.25, egui::Color32::from_rgb(35, 42, 130)),
        (0.5, egui::Color32::from_rgb(20, 165, 175)),
        (0.75, egui::Color32::from_rgb(235, 205, 45)),
        (1.0, egui::Color32::from_rgb(235, 55, 40)),
    ];
    let t = t.clamp(0.0, 1.0);
    for pair in STOPS.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if t <= t1 {
            let local = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
            let lerp = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * local).round() as u8;
            return egui::Color32::from_rgb(
                lerp(c0.r(), c1.r()),
                lerp(c0.g(), c1.g()),
                lerp(c0.b(), c1.b()),
            );
        }
    }
    STOPS[STOPS.len() - 1].1
}

/// Converts a normalized `0.0..=1.0` position across a *whole* audio
/// file into a `0.0..=1.0` fraction of the *currently visible*
/// zoom/scroll window (`scroll_secs..scroll_secs+visible_secs`) — the
/// piece every marker/region/playhead call needs once a waveform plot
/// can be zoomed/panned to show only part of the file. `total_secs <=
/// 0.0` (nothing loaded) returns `whole_frac` unchanged, matching plain
/// unzoomed behavior for that degenerate case. Originally the Sampler's
/// own (`ui/sampler_ui.rs`'s loop markers/crossfade/envelope curve);
/// pulled out here once the Recorder's own take waveform needed the same
/// "whole-file fraction vs. on-screen fraction" conversion for its
/// selection markers.
pub(crate) fn whole_frac_to_visible_frac(
    whole_frac: f32,
    total_secs: f32,
    scroll_secs: f32,
    visible_secs: f32,
) -> f32 {
    if total_secs <= 0.0 {
        return whole_frac;
    }
    let time_secs = whole_frac * total_secs;
    (time_secs - scroll_secs) / visible_secs.max(0.0001)
}

/// The inverse of [`whole_frac_to_visible_frac`] — used to write a
/// dragged marker's new on-screen position back into whichever control
/// stores it as a fraction of the whole file.
pub(crate) fn visible_frac_to_whole_frac(
    visible_frac: f32,
    total_secs: f32,
    scroll_secs: f32,
    visible_secs: f32,
) -> f32 {
    if total_secs <= 0.0 {
        return visible_frac;
    }
    let time_secs = scroll_secs + visible_frac * visible_secs;
    (time_secs / total_secs).clamp(0.0, 1.0)
}

/// Bar lines (numbered, more prominent) and beat lines (thin, unlabeled,
/// only drawn once they're far enough apart on screen to read as
/// separate marks rather than noise) across a waveform plot's *currently
/// visible* window — computed fresh from `tempo_bpm`/`beats_per_bar`
/// every call, never cached, so a live tempo change in the main
/// transport moves this grid on the very next frame. Shared by the
/// Sampler's own waveform view and the Recorder's take view — both are
/// "here's a chunk of audio, here's where the beat grid falls across
/// it," with no per-panel state of their own.
pub(crate) fn draw_tempo_grid(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    tempo_bpm: f32,
    beats_per_bar: u32,
    scroll_secs: f32,
    visible_secs: f32,
) {
    if tempo_bpm <= 0.0 || visible_secs <= 0.0 {
        return;
    }
    let beats_per_bar = beats_per_bar.max(1);
    let secs_per_beat = 60.0 / tempo_bpm;
    let secs_per_bar = secs_per_beat * beats_per_bar as f32;
    let visuals = ui.visuals();
    let painter = ui.painter().with_clip_rect(plot_rect);

    let px_per_beat = plot_rect.width() * secs_per_beat / visible_secs;
    if px_per_beat >= 6.0 {
        let first_beat = (scroll_secs / secs_per_beat).floor() as i64;
        let last_beat = ((scroll_secs + visible_secs) / secs_per_beat).ceil() as i64;
        for beat in first_beat.max(0)..=last_beat.max(0) {
            if beat % beats_per_bar as i64 == 0 {
                continue; // bar lines below are drawn more prominently
            }
            let x = super::timeline::span_to_x(
                plot_rect,
                beat as f32 * secs_per_beat,
                scroll_secs,
                visible_secs,
            );
            painter.line_segment(
                [
                    egui::pos2(x, plot_rect.top()),
                    egui::pos2(x, plot_rect.bottom()),
                ],
                egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.35)),
            );
        }
    }

    let first_bar = (scroll_secs / secs_per_bar).floor() as i64;
    let last_bar = ((scroll_secs + visible_secs) / secs_per_bar).ceil() as i64;
    for bar in first_bar.max(0)..=last_bar.max(0) {
        let x = super::timeline::span_to_x(
            plot_rect,
            bar as f32 * secs_per_bar,
            scroll_secs,
            visible_secs,
        );
        painter.line_segment(
            [
                egui::pos2(x, plot_rect.top()),
                egui::pos2(x, plot_rect.bottom()),
            ],
            egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.6)),
        );
        painter.text(
            egui::pos2(x + 2.0, plot_rect.top() + 1.0),
            egui::Align2::LEFT_TOP,
            format!("{}", bar + 1),
            egui::FontId::proportional(9.0),
            visuals.weak_text_color(),
        );
    }
}

/// One axis of a "drag a point on a mapped canvas" gesture: given the
/// point's own current on-screen coordinate along this axis, this
/// frame's screen-space drag delta along the same axis, the screen-
/// space range to clamp the result into (so a fast drag can't push the
/// point's *reprojected* position outside the canvas before the
/// caller's own domain-side clamp ever runs), and the axis' own
/// `screen -> domain` mapping (e.g. `parametric_eq_ui.rs`'s logarithmic
/// `x_to_freq`, or a plain linear percentage axis), returns the new
/// domain-space value the point should take on this frame. Correct for
/// a nonlinear axis, unlike scaling `drag_delta` by a fixed per-pixel
/// ratio — re-derives the domain value at the new screen position
/// rather than trying to convert the delta itself.
pub(crate) fn drag_axis_value(
    current_screen: f32,
    delta: f32,
    screen_range: std::ops::RangeInclusive<f32>,
    to_domain: impl Fn(f32) -> f32,
) -> f32 {
    to_domain((current_screen + delta).clamp(*screen_range.start(), *screen_range.end()))
}

/// Resolves what a press on a canvas of draggable points actually
/// grabbed, and remembers it across every frame of that same press —
/// re-hit-testing against the pointer's *current* (already-moved)
/// position every frame would drift onto the wrong point as soon as a
/// point that's being dragged stops being the nearest thing to where
/// the press originally landed. The same "resolve once at press,
/// remember it" idiom `piano_roll.rs::DragState` and `automation_ui.rs`'s
/// own `Grabbed` enum each independently built inline; this is the
/// shared version.
///
/// `candidates` yields every grabbable point's own id and current
/// on-screen position; whichever is closest to the press origin, if
/// within `hit_test_radius`, is what gets remembered and returned for
/// the rest of the press. Returns `None` once nothing is pressed (or
/// the press started outside `canvas_rect`, or nothing was within
/// range), clearing whatever this canvas had remembered — a caller
/// that also needs a "grabbed nothing in particular, but the press
/// started on the canvas" fallback (e.g. bending a curve segment, or
/// adding a new point on empty space) checks `press_origin()` itself
/// the same way this function does, since that's cheap and doesn't
/// need its own memory slot.
pub(crate) fn drag_point_2d<T: Copy + PartialEq + Send + Sync + 'static>(
    ui: &mut egui::Ui,
    id: egui::Id,
    canvas_rect: egui::Rect,
    hit_test_radius: f32,
    candidates: impl Iterator<Item = (T, egui::Pos2)>,
) -> Option<T> {
    let grabbed_key = id.with("drag_point_2d_grabbed");
    let Some(press_pos) = ui
        .input(|i| i.pointer.press_origin())
        .filter(|p| canvas_rect.contains(*p))
    else {
        ui.memory_mut(|m| m.data.remove::<T>(grabbed_key));
        return None;
    };
    if let Some(grabbed) = ui.memory(|m| m.data.get_temp::<T>(grabbed_key)) {
        return Some(grabbed);
    }
    let hit = candidates
        .map(|(item, pos)| (item, pos.distance(press_pos)))
        .filter(|&(_, d)| d <= hit_test_radius)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(item, _)| item);
    if let Some(item) = hit {
        ui.memory_mut(|m| m.data.insert_temp(grabbed_key, item));
    }
    hit
}

// ============================================================
// Dynamics transfer-curve graph + gain-reduction meter — the Gate/
// Compressor/Limiter panels' own shared widgets (`plans/O.Dynamics.md`
// section 2), built on `drag_axis_value`/`drag_point_2d` above rather
// than a fourth bespoke drag implementation (that section's own reuse
// note). Generic over `dynamics_core::GainComputer` so the exact same
// function draws a Compressor's above-threshold curve and a Gate's
// below-threshold one — the same curve family under the hood (see that
// struct's own doc comment), just a different `GainMode`.
// ============================================================

/// Which of [`transfer_curve_graph`]'s two draggable handles a press
/// grabbed — which control it adjusts, and hence which axis its drag
/// moves along.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TransferCurveHandle {
    Threshold,
    Ratio,
}

/// Vertical screen pixels of ratio-handle drag per unit of `ratio` — a
/// fixed sensitivity, not an analytic inverse of the curve (the curve
/// isn't linear in ratio at a fixed screen position, so there's no
/// single correct "pixels per ratio unit" to solve for) — the same
/// pragmatic "good enough to feel responsive" approach a curve-handle
/// drag gesture takes in every researched reference plugin.
const RATIO_DRAG_PIXELS_PER_UNIT: f32 = 6.0;

/// Draws a static "input level (dB) on x, output level (dB) on y"
/// transfer curve for `computer` into a `size`-sized area, with a
/// draggable threshold marker and a draggable ratio marker — the
/// dynamics equivalent of the Parametric EQ's own frequency-response
/// graph (`ui/parametric_eq_ui.rs`), same underlying approach (hand-
/// painted via `egui::Painter`, coordinate-mapping closures, draggable
/// control points via `drag_point_2d`/`drag_axis_value`), different
/// axes. `db_range` is the same span on both axes (a square plot,
/// matching every reference dynamics-plugin UI researched for `plans/
/// O.Dynamics.md`); `threshold_range`/`ratio_range` bound what a drag
/// can push `computer.threshold_db`/`.ratio` to (matching the real
/// `clap.params` range for each).
///
/// Mutates `computer` directly and returns whether either value changed
/// this frame — the caller pushes whichever changed back into the real
/// `clap.params` control (`computer` itself is caller-owned scratch,
/// rebuilt fresh from the live params every frame the same way every
/// other per-frame UI-side derived value already is, so there's nothing
/// further to reconcile).
pub(crate) fn transfer_curve_graph(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: egui::Vec2,
    computer: &mut GainComputer,
    db_range: std::ops::RangeInclusive<f32>,
    threshold_range: std::ops::RangeInclusive<f32>,
    ratio_range: std::ops::RangeInclusive<f32>,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    // Every color pulled out as an owned `Color32` up front, rather than
    // a long-lived `&Visuals` borrow of `ui` — `drag_point_2d` below
    // needs `&mut ui`, which a live `ui.visuals()` reference would
    // conflict with.
    let bg_color = ui.visuals().extreme_bg_color;
    let weak_text_color = ui.visuals().weak_text_color();
    let strong_text_color = ui.visuals().strong_text_color();
    let border_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    ui.painter().rect_filled(rect, 2.0, bg_color);

    let db_min = *db_range.start();
    let db_max = *db_range.end();
    let span = (db_max - db_min).max(1.0);
    let to_x = |db: f32| rect.left() + (db - db_min) / span * rect.width();
    let to_y = |db: f32| rect.bottom() - (db - db_min) / span * rect.height();
    let x_to_db = |x: f32| db_min + (x - rect.left()) / rect.width().max(1.0) * span;

    // Reference gridlines every 20dB — same "skip drawing noise once
    // lines would be closer together than they'd read as separate
    // marks" spirit `draw_tempo_grid` already uses, just a fixed step
    // here since a dB axis (unlike a beat grid) never needs to adapt to
    // a live tempo.
    const GRID_STEP_DB: f32 = 20.0;
    let grid_color = weak_text_color.gamma_multiply(0.25);
    let mut grid_db = (db_min / GRID_STEP_DB).ceil() * GRID_STEP_DB;
    while grid_db <= db_max {
        let x = to_x(grid_db);
        let y = to_y(grid_db);
        ui.painter().line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(1.0_f32, grid_color),
        );
        ui.painter().line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(1.0_f32, grid_color),
        );
        grid_db += GRID_STEP_DB;
    }

    // The unity diagonal — the baseline reference every researched
    // dynamics-plugin transfer graph draws the real curve against.
    ui.painter().line_segment(
        [
            egui::pos2(to_x(db_min), to_y(db_min)),
            egui::pos2(to_x(db_max), to_y(db_max)),
        ],
        egui::Stroke::new(1.0_f32, weak_text_color),
    );

    // The curve itself, one segment per pixel column — cheap enough (a
    // few hundred `gain_db` calls) to just recompute every frame, same
    // as the EQ's own frequency-response curve.
    let accent = theme::palette().active_note;
    let output_db = |input_db: f32| (input_db + computer.gain_db(input_db)).clamp(db_min, db_max);
    let steps = (rect.width().round() as usize).max(2);
    let curve_points: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let x_db = db_min + span * i as f32 / steps as f32;
            egui::pos2(to_x(x_db), to_y(output_db(x_db)))
        })
        .collect();
    ui.painter().add(egui::Shape::line(
        curve_points,
        egui::Stroke::new(2.0_f32, accent),
    ));

    // Threshold handle sits on the curve directly above/below the
    // threshold itself; the ratio handle sits on the curve at the far
    // edge in whichever direction it actually bends (Compress: the loud
    // end; Expand: the quiet end) — the point where the curve's own
    // slope is most visibly "ratio", same place a user's eye already
    // goes to judge how strong the effect is.
    let threshold_pos = egui::pos2(
        to_x(computer.threshold_db),
        to_y(output_db(computer.threshold_db)),
    );
    let ratio_x_db = if computer.mode == GainMode::Compress {
        db_max
    } else {
        db_min
    };
    let ratio_pos = egui::pos2(to_x(ratio_x_db), to_y(output_db(ratio_x_db)));

    let grabbed = drag_point_2d(
        ui,
        id.with("handle"),
        rect,
        14.0,
        [
            (TransferCurveHandle::Threshold, threshold_pos),
            (TransferCurveHandle::Ratio, ratio_pos),
        ]
        .into_iter(),
    );

    let mut changed = false;
    if response.dragged() {
        let delta = response.drag_delta();
        match grabbed {
            Some(TransferCurveHandle::Threshold) => {
                let new_threshold = drag_axis_value(
                    threshold_pos.x,
                    delta.x,
                    rect.left()..=rect.right(),
                    x_to_db,
                )
                .clamp(*threshold_range.start(), *threshold_range.end());
                if (new_threshold - computer.threshold_db).abs() > f32::EPSILON {
                    computer.threshold_db = new_threshold;
                    changed = true;
                }
            }
            Some(TransferCurveHandle::Ratio) => {
                // Dragging away from the diagonal (down, for a
                // Compress curve bending down-right; up, for an Expand
                // curve bending down-left) increases ratio — toward it
                // decreases.
                let away_from_diagonal = if computer.mode == GainMode::Compress {
                    delta.y
                } else {
                    -delta.y
                };
                let new_ratio = (computer.ratio + away_from_diagonal / RATIO_DRAG_PIXELS_PER_UNIT)
                    .clamp(*ratio_range.start(), *ratio_range.end());
                if (new_ratio - computer.ratio).abs() > f32::EPSILON {
                    computer.ratio = new_ratio;
                    changed = true;
                }
            }
            None => {}
        }
    }

    ui.painter()
        .rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, border_color));
    for (pos, weight) in [(threshold_pos, 1.0), (ratio_pos, 0.7)] {
        ui.painter()
            .circle_filled(pos, 4.0, accent.gamma_multiply(weight));
        ui.painter()
            .circle_stroke(pos, 4.0, egui::Stroke::new(1.0_f32, strong_text_color));
    }

    changed
}

/// Ballistics for every [`gain_reduction_meter`] — a short hold (long
/// enough that a brief, fast-recovering reduction is still visible for a
/// moment) then a decay quick enough to still read as "current," same
/// spirit as `metering::CPU_LOAD_HOLD_SECONDS`/`_DECAY_PERCENT_PER_SECOND`.
const GAIN_REDUCTION_METER_HOLD_SECONDS: f32 = 0.15;
const GAIN_REDUCTION_METER_DECAY_DB_PER_SECOND: f32 = 40.0;

/// A small moving bar showing the current gain reduction in dB, shared
/// verbatim across the Gate/Compressor/Limiter panels (`plans/
/// O.Dynamics.md` section 2's own "Gain-reduction meter" — deliberately
/// small/simple, not overthought). Reuses `metering::PeakHold`/
/// `vu_fraction` for the ballistics/mapping rather than re-deriving
/// hold/decay math a third time; its own `PeakHold` lives in egui's
/// per-widget memory, keyed by `id` (same "small continuous state, no
/// need for a dedicated struct field" idiom `ui/delay_ui.rs`'s own
/// `time_knob` already uses for its raw drag position), so each caller
/// just needs a stable, unique `id` rather than a field of its own to
/// thread through. `gain_reduction_db` is the plugin's own real
/// per-block value (`clap_host::ClapEffect::dynamics_meter`), never a
/// display-side approximation — see `plans/O.Dynamics.md` section 4's
/// own explicit requirement on this. `max_db` is how much reduction
/// reads as "full" (the bar's own dB range is `0.0..=max_db`, unlike a
/// level VU meter's dB-below-full-scale range).
pub(crate) fn gain_reduction_meter(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: egui::Vec2,
    gain_reduction_db: f32,
    max_db: f32,
    dt_seconds: f32,
) {
    // `PeakHold` is built for "louder is bigger" — gain reduction is
    // "more negative is more active," so it's held/decayed on the
    // *positive* magnitude of the reduction instead, then mapped back.
    let held_reduction_db = ui
        .memory_mut(|m| {
            let hold = m.data.get_temp_mut_or_insert_with(id, || {
                metering::PeakHold::new(
                    GAIN_REDUCTION_METER_HOLD_SECONDS,
                    GAIN_REDUCTION_METER_DECAY_DB_PER_SECOND,
                )
            });
            hold.update(-gain_reduction_db, dt_seconds)
        })
        .max(0.0);
    let fraction = metering::vu_fraction(held_reduction_db, 0.0, max_db.max(1.0));

    let (rect, _response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let visuals = ui.visuals();
    ui.painter()
        .rect_filled(rect, 2.0, visuals.extreme_bg_color);
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color),
    );
    if fraction > 0.0 {
        // Fills from the *top* down — a gain-reduction meter reads as
        // "how far it's pulled down from nothing," the mirror of a
        // level meter's own "how far it's filled up from silence."
        let filled = egui::Rect::from_min_max(
            rect.min,
            egui::pos2(rect.max.x, rect.min.y + rect.height() * fraction),
        );
        ui.painter()
            .rect_filled(filled, 2.0, theme::palette().mute_active);
    }
    ui.painter().text(
        rect.center_top() + egui::vec2(0.0, 2.0),
        egui::Align2::CENTER_TOP,
        format!("-{held_reduction_db:.1} dB"),
        egui::FontId::proportional(9.0),
        visuals.strong_text_color(),
    );
}

/// How many of the most recent mono-downmixed samples a [`dynamics_
/// waveform_overlay_ui`] plot shows — about 170ms at 48kHz, enough to
/// read a transient's own shape without needing a scroll/zoom control
/// for what's meant as a "what's happening right now" strip, not a
/// Sampler-style whole-file editor.
const DYNAMICS_WAVEFORM_WINDOW_SAMPLES: usize = 8192;

/// The dim-original + accent-processed waveform overlay `plans/
/// O.Dynamics.md` section 2 asks for, on top of the exact same two-
/// layer primitive the Sampler's own editor uses (`waveform_frame_ui`/
/// `waveform_peaks_ui`) — draws `tap`'s own most recent pre- and post-
/// processing audio (`effects::SpectrumTap`, already captured host-side
/// by `EffectChain::process` for whichever slot opted in) so a user
/// sees exactly what's being pulled down/gated out in context, not just
/// an abstract meter. Same trace colors `ui/sampler_ui.rs` already
/// established for "dim original behind an accent-color edited trace."
pub(crate) fn dynamics_waveform_overlay_ui(
    ui: &mut egui::Ui,
    height: f32,
    tap: &effects::SpectrumTap,
) {
    let mut pre = vec![0.0f32; DYNAMICS_WAVEFORM_WINDOW_SAMPLES];
    let mut post = vec![0.0f32; DYNAMICS_WAVEFORM_WINDOW_SAMPLES];
    {
        let ring = tap.pre.lock_ignore_poison();
        ring.copy_latest(&mut pre);
    }
    {
        let ring = tap.post.lock_ignore_poison();
        ring.copy_latest(&mut post);
    }

    let response = waveform_frame_ui(ui, height);
    let rect = response.rect;
    let bucket_count = (rect.width().round() as usize).max(1);
    let pre_peaks = compute_waveform_peaks_with(
        DYNAMICS_WAVEFORM_WINDOW_SAMPLES,
        1,
        bucket_count,
        |_ch, frame| pre[frame as usize],
    );
    let post_peaks = compute_waveform_peaks_with(
        DYNAMICS_WAVEFORM_WINDOW_SAMPLES,
        1,
        bucket_count,
        |_ch, frame| post[frame as usize],
    );
    waveform_peaks_ui(
        ui,
        rect,
        &pre_peaks,
        name_color::lighten_toward_white(ui.visuals().panel_fill, 0.2),
    );
    waveform_peaks_ui(
        ui,
        rect,
        &post_peaks,
        ui.visuals().widgets.inactive.fg_stroke.color,
    );
}

// ============================================================
// AHDSR envelope curve overlay — a generic capability (any
// `resampling::AdsrParams`, not Sampler-specific) first, applied to the
// Sampler's own waveform view in `ui/sampler_ui.rs`
// (`plans/G.BetterSampler.md` section 5: "AHDSR-curve, incl. effect of
// tension, is plotted accurately on the waveform").
// ============================================================

/// One point of an amplitude envelope's shape: `x` is a normalized
/// position (`0.0..=1.0`) across whatever reference duration the caller
/// chose, `level` is the envelope's own `0.0..=1.0` output at that
/// instant.
pub(crate) struct EnvelopePoint {
    pub x: f32,
    pub level: f32,
}

/// Samples `params`'s own shape into `sample_count` evenly-spaced
/// points across `[0, total_secs]` seconds, releasing at
/// `release_at_secs` (clamped into `0.0..=total_secs`) — runs the exact
/// same `resampling::AdsrEnvelope` state machine real playback uses
/// (driven at a "sample rate" of `sample_count / total_secs`, i.e. one
/// step per output point), rather than re-deriving the stage math by
/// hand, so this can never quietly drift from what a triggered note
/// actually does, tensions included. `total_secs <= 0.0` or
/// `sample_count < 2` both return an empty `Vec` (nothing meaningful to
/// plot).
pub(crate) fn envelope_curve_points(
    params: resampling::AdsrParams,
    total_secs: f32,
    release_at_secs: f32,
    sample_count: usize,
) -> Vec<EnvelopePoint> {
    if total_secs <= 0.0 || sample_count < 2 {
        return Vec::new();
    }
    let virtual_sample_rate = (sample_count - 1) as f32 / total_secs;
    let mut env = resampling::AdsrEnvelope::new(params, virtual_sample_rate);
    let release_at = release_at_secs.clamp(0.0, total_secs);
    let mut released = false;
    (0..sample_count)
        .map(|i| {
            let x = i as f32 / (sample_count - 1) as f32;
            let t = x * total_secs;
            if !released && t >= release_at {
                env.note_off();
                released = true;
            }
            EnvelopePoint {
                x,
                level: env.advance(),
            }
        })
        .collect()
}

/// Draws an envelope curve (from [`envelope_curve_points`]) as a line
/// overlay on top of a waveform (or any other) plot rect. `points`' own
/// `x` is allowed to fall outside `0.0..=1.0` (the caller's envelope can
/// be shorter *or* longer than whatever window `plot_rect` currently
/// shows — the Sampler's own AHDSR curve, plotted at the envelope's
/// real configured duration rather than stretched to fit the sample,
/// routinely does this: a fast envelope on a long sample ends well
/// inside the box, a slow one on a short sample runs past its edge).
/// Clipped to `plot_rect` (same as `draw_tempo_grid`'s own painter) so
/// an out-of-range portion is cropped clean at the box's own edge
/// rather than bleeding into whatever UI sits alongside it.
pub(crate) fn envelope_curve_overlay_ui(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    points: &[EnvelopePoint],
    color: egui::Color32,
) {
    if points.len() < 2 {
        return;
    }
    let pts: Vec<egui::Pos2> = points
        .iter()
        .map(|p| {
            egui::pos2(
                plot_rect.left() + p.x * plot_rect.width(),
                plot_rect.bottom() - p.level.clamp(0.0, 1.0) * plot_rect.height(),
            )
        })
        .collect();
    ui.painter()
        .with_clip_rect(plot_rect)
        .add(egui::Shape::line(pts, egui::Stroke::new(1.5f32, color)));
}

/// A slider over a MIDI note number, its drag handle only — no value
/// text at all (so nothing here is click-to-type-a-number editable),
/// with a plain, non-interactive label showing the standard note name
/// ("C4", "D#4", ...) right after it as pure feedback from wherever the
/// handle currently sits. First built for the Sampler's own Root Key,
/// kept generic here for any future control that means a MIDI note (a
/// filter's key-tracking root, an arpeggiator's range, ...).
pub(crate) fn note_name_slider_ui(
    ui: &mut egui::Ui,
    value: &mut f32,
    min: f32,
    max: f32,
) -> egui::Response {
    let response = ui.add(egui::Slider::new(value, min..=max).show_value(false));
    ui.label(crate::piano_roll::note_name(
        value.round().clamp(0.0, 127.0) as u8,
    ));
    response
}

#[cfg(test)]
mod envelope_curve_points_tests {
    use super::*;
    use resampling::AdsrParams;

    #[test]
    fn empty_for_non_positive_duration_or_too_few_samples() {
        let params = AdsrParams::default();
        assert!(envelope_curve_points(params, 0.0, 0.0, 10).is_empty());
        assert!(envelope_curve_points(params, 1.0, 0.0, 1).is_empty());
    }

    #[test]
    fn reaches_full_level_after_attack_and_holds_until_release() {
        let params = AdsrParams {
            attack_secs: 0.1,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.2,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 1.0, 0.8, 100);
        // Well after attack, well before release: should be at (or very
        // near) full level.
        let mid = &points[50]; // x ~= 0.5s
        assert!(
            mid.level > 0.95,
            "expected near-full level mid-sustain, got {}",
            mid.level
        );
    }

    #[test]
    fn drops_toward_zero_after_release_point() {
        let params = AdsrParams {
            attack_secs: 0.01,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.05,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 1.0, 0.5, 200);
        let last = points.last().unwrap();
        assert!(
            last.level < 0.1,
            "expected the envelope to have released to near-silence by the end, got {}",
            last.level
        );
    }

    #[test]
    fn starts_near_zero_with_a_slow_attack() {
        let params = AdsrParams {
            attack_secs: 0.5,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.1,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 1.0, 0.9, 100);
        assert!(
            points[0].level < 0.1,
            "expected a slow attack to start near silence, got {}",
            points[0].level
        );
    }
}

#[cfg(test)]
mod waveform_peaks_tests {
    use super::*;

    /// Thin helper matching the old, now-removed `compute_waveform_
    /// peaks` convenience wrapper's own shape (a plain interleaved
    /// slice) — every real call site reads through a closure instead
    /// (an offset sub-range, or `SampleAsset::read_edited`), but these
    /// tests are exercising the bucketing algorithm itself, which is
    /// simplest to express against a flat slice.
    fn peaks_of(samples: &[f32], channels: u16, bucket_count: usize) -> Vec<(f32, f32)> {
        let channels_n = channels.max(1) as usize;
        let frame_count = samples.len() / channels_n;
        compute_waveform_peaks_with(frame_count, channels, bucket_count, |ch, frame| {
            samples[frame as usize * channels_n + ch]
        })
    }

    #[test]
    fn empty_input_produces_no_peaks() {
        assert!(peaks_of(&[], 1, 10).is_empty());
        assert!(peaks_of(&[1.0, 2.0], 1, 0).is_empty());
    }

    #[test]
    fn mono_peaks_capture_min_and_max_per_bucket() {
        // 8 mono frames split into 2 buckets of 4 each.
        let samples = [0.1, -0.5, 0.9, 0.2, -0.9, 0.3, 0.1, 0.0];
        let peaks = peaks_of(&samples, 1, 2);
        assert_eq!(peaks.len(), 2);
        assert!((peaks[0].0 - -0.5).abs() < 1e-6 && (peaks[0].1 - 0.9).abs() < 1e-6);
        assert!((peaks[1].0 - -0.9).abs() < 1e-6 && (peaks[1].1 - 0.3).abs() < 1e-6);
    }

    #[test]
    fn stereo_channels_are_averaged() {
        // One stereo frame: L=1.0, R=-1.0 -> averaged to 0.0.
        let samples = [1.0, -1.0];
        let peaks = peaks_of(&samples, 2, 1);
        assert_eq!(peaks, vec![(0.0, 0.0)]);
    }

    #[test]
    fn bucket_count_larger_than_frame_count_still_covers_every_frame() {
        let samples = [0.5, -0.5];
        let peaks = peaks_of(&samples, 1, 10);
        assert_eq!(peaks.len(), 10);
        // Every frame still ends up in *some* bucket — the overall min/max
        // across all buckets should match the data's own.
        let overall_min = peaks.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
        let overall_max = peaks.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max);
        assert!((overall_min - -0.5).abs() < 1e-6);
        assert!((overall_max - 0.5).abs() < 1e-6);
    }
}

#[cfg(test)]
mod width_ballooning_regression_probe {
    use super::*;
    use crate::ClapInstrumentHandle;
    use std::path::PathBuf;
    use std::sync::Mutex;

    fn synthetic_adsr_handle() -> Arc<ClapInstrumentHandle> {
        let controls = ADSR_PARAM_NAMES
            .iter()
            .map(|name| {
                effects::EffectControl::new(
                    name.to_string(),
                    Arc::new(crate::atomic_value::AtomicF32::new(0.5)),
                    0.0,
                    1.0,
                    0.5,
                )
            })
            .collect();
        Arc::new(ClapInstrumentHandle {
            plugin_path: PathBuf::new(),
            plugin_id: "probe".to_string(),
            display_name: "probe".to_string(),
            controls,
            sample_path: Mutex::new(None),
        })
    }

    /// Regression guard for a real bug: `labeled_knob_control`/
    /// `nested_knob_control` used to wrap their contents in
    /// `vertical_centered` (`Layout::top_down(Align::Center)`) with no
    /// explicit width bound. Center/Max cross-axis alignment needs a
    /// reference frame to center within, and when it isn't handed one,
    /// egui's placer "pretends" the whole *available* frame was used
    /// (`Placer::advance_after_rects`'s own doc comment) — so this
    /// cluster silently reported however wide its ambient container
    /// happened to be, instead of its own ~150px content width. That's
    /// harmless inside an already-fixed-width pane, but TriadicSynth's own
    /// Osc cards size themselves to content (no fixed width), and this
    /// cluster's own up-front width-measurement probe used the same
    /// unbounded shape — so the bug stretched both the Osc cards and
    /// the whole wrapper window out to the container's full width. Fixed
    /// by reserving an explicit `size.px()`-wide column first
    /// (`allocate_ui_with_layout`) before centering inside it.
    #[test]
    fn adsr_cluster_does_not_balloon_in_an_ultra_wide_container() {
        let handle = synthetic_adsr_handle();
        let ctx = egui::Context::default();
        let indices: Vec<usize> = (0..8).collect();
        let mut width = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            // A deliberately huge central panel — the same shape of
            // "unbounded available width" that an Osc card (and the
            // envelope-width measurement probe) hand down to this
            // cluster in `triadic_synth_ui`.
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(3000.0);
                width = ui
                    .horizontal(|ui| {
                        draw_adsr_knob_cluster(ui, &handle, &indices, 1, AdsrLabels::Short, 1.0);
                    })
                    .response
                    .rect
                    .width();
            });
        });
        assert!(
            width < 300.0,
            "ADSR cluster ballooned to the container's width instead of its own content: {width}px"
        );
    }
}
