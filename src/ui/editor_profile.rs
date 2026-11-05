//! What an automation clip's value axis looks like and snaps to, chosen by the clip's kind:
//! the one place the editor, the lane gestures (Tracks lane, piano roll lane, tempo row) and
//! the point menu ask. Points stay 0..100 % of the clip's axis; the profile only names that
//! axis (labels, grid lines, typed text) and where a dragged value lands.

use crate::automation::modes::{add_offset_of_percent, NEUTRAL_PERCENT};
use crate::automation::tempo::{
    bpm_of_percent, factor_of_percent, percent_of_bpm, percent_of_factor,
};
use crate::automation::{ClipDomain, ClipMode};
use crate::ui::point_menu::ValueAxis;

/// The top of every kind's axis, in percent.
const AXIS_TOP: f32 = 100.0;
/// A knob axis snaps to this many steps over 0..100 %.
const KNOB_GRID_STEPS: u32 = 10;
/// An adjustment snaps to 20 steps of 2^0.1 over its 0.5x..2x axis: 5 % of the axis each.
const FACTOR_SNAP_PERCENT: f32 = 5.0;
/// A tempo snaps to whole BPM; with snapping bypassed (the fine modifier) to a tenth.
const BPM_SNAP: f32 = 1.0;
const BPM_FINE_SNAP: f32 = 0.1;
/// An Add axis snaps to 5 percentage points of the knob's travel (the axis is 100 wide).
const ADD_SNAP_PERCENT: f32 = 5.0;
/// Where an Add axis puts its labels and grid lines, in 0..100 (-50, -25, 0, +25, +50 %).
const ADD_LABEL_STEP: f32 = 25.0;

/// The axis of one kind of automation clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EditorProfile {
    domain: ClipDomain,
    mode: ClipMode,
}

impl EditorProfile {
    pub(crate) fn of(domain: ClipDomain, mode: ClipMode) -> Self {
        Self { domain, mode }
    }

    /// What "Set value…" types and where a dragged value snaps (`ValueAxis::snap`).
    pub(crate) fn axis(self) -> ValueAxis {
        match (self.domain, self.mode) {
            (ClipDomain::Knob, ClipMode::Absolute) => ValueAxis::percent(0.0, 100.0, 100.0),
            (ClipDomain::Knob, ClipMode::Add) => ValueAxis::new(
                0.0,
                100.0,
                |v| signed(add_offset_of_percent(v)),
                |text| {
                    let offset = number_without(text, &["%"], &[])?;
                    Some(offset + NEUTRAL_PERCENT)
                },
            )
            .with_snap(|v, snapping| {
                if snapping {
                    ((v / ADD_SNAP_PERCENT).round() * ADD_SNAP_PERCENT).clamp(0.0, AXIS_TOP)
                } else {
                    v
                }
            }),
            // Tempo has no Add (`clip_fits` refuses it); it reads as Absolute.
            (ClipDomain::Tempo, ClipMode::Absolute | ClipMode::Add) => ValueAxis::new(
                0.0,
                100.0,
                |v| format!("{} BPM", trimmed(bpm_of_percent(v), 1)),
                |text| {
                    let bpm = number_without(text, &["bpm"], &[])?;
                    Some(percent_of_bpm(bpm))
                },
            )
            .with_snap(|v, snapping| {
                let step = if snapping { BPM_SNAP } else { BPM_FINE_SNAP };
                let bpm = (bpm_of_percent(v) / step).round() * step;
                percent_of_bpm(bpm).clamp(0.0, AXIS_TOP)
            }),
            (_, ClipMode::Multiply) => ValueAxis::new(
                0.0,
                100.0,
                |v| format!("\u{d7}{}", trimmed(factor_of_percent(v), 2)),
                |text| {
                    let factor = number_without(text, &["x", "\u{d7}"], &["x", "\u{d7}"])?;
                    (factor > 0.0).then(|| percent_of_factor(factor))
                },
            )
            .with_snap(|v, snapping| {
                if snapping {
                    ((v / FACTOR_SNAP_PERCENT).round() * FACTOR_SNAP_PERCENT).clamp(0.0, AXIS_TOP)
                } else {
                    v
                }
            }),
        }
    }

    /// The numbers beside the value axis: where (0..100) and what they read.
    pub(crate) fn labels(self) -> Vec<(f32, String)> {
        match (self.domain, self.mode) {
            (ClipDomain::Knob, ClipMode::Absolute) => (0..=5)
                .map(|i| {
                    let pct = i as f32 * 20.0;
                    (pct, format!("{pct}%"))
                })
                .collect(),
            (ClipDomain::Knob, ClipMode::Add) => (0..=4)
                .map(|i| {
                    let pct = i as f32 * ADD_LABEL_STEP;
                    (pct, format!("{}%", signed(add_offset_of_percent(pct))))
                })
                .collect(),
            (ClipDomain::Tempo, ClipMode::Absolute | ClipMode::Add) => {
                [40.0, 100.0, 150.0, 200.0, 250.0, 300.0]
                    .into_iter()
                    .map(|bpm| (percent_of_bpm(bpm), trimmed(bpm, 0)))
                    .collect()
            }
            (_, ClipMode::Multiply) => [0.5, 0.75, 1.0, 1.5, 2.0]
                .into_iter()
                .map(|f| (percent_of_factor(f), format!("\u{d7}{}", trimmed(f, 2))))
                .collect(),
        }
    }

    /// The horizontal lines of the editor's value grid, as 0..100 positions.
    pub(crate) fn grid_lines(self) -> Vec<f32> {
        match (self.domain, self.mode) {
            (ClipDomain::Knob, ClipMode::Absolute) => (0..=KNOB_GRID_STEPS)
                .map(|i| i as f32 * 100.0 / KNOB_GRID_STEPS as f32)
                .collect(),
            _ => self.labels().into_iter().map(|(pct, _)| pct).collect(),
        }
    }

    /// What the editor's target label says about the axis.
    pub(crate) fn hover(self) -> &'static str {
        match (self.domain, self.mode) {
            (ClipDomain::Knob, ClipMode::Absolute) => "The curve is this knob's travel, 0-100 %",
            (ClipDomain::Knob, ClipMode::Add) => {
                "The curve is added to this knob's value, -50 to +50 % of its travel"
            }
            (ClipDomain::Knob, ClipMode::Multiply) => {
                "The curve scales this knob's value from its low end, \u{d7}0.5 to \u{d7}2 \
                 (a Pan at its centre swings \u{d7}0.5 to 25 % and \u{d7}2 to 100 %)"
            }
            (ClipDomain::Tempo, ClipMode::Multiply) => {
                "The curve scales the tempo under it, \u{d7}0.5 to \u{d7}2"
            }
            (ClipDomain::Tempo, _) => "The curve is the tempo, 40-300 BPM",
        }
    }
}

/// `offset` with a leading plus when positive, at most two decimals.
fn signed(offset: f32) -> String {
    match offset {
        o if o > 0.0 => format!("+{}", trimmed(o, 2)),
        o if o < 0.0 => trimmed(o, 2),
        _ => "0".to_string(),
    }
}

/// `value` with at most `places` decimals, trailing zeros dropped.
fn trimmed(value: f32, places: usize) -> String {
    let text = format!("{value:.places$}");
    if places == 0 {
        text
    } else {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// The finite number in `text` after dropping a trailing unit from `suffixes` and a leading
/// one from `prefixes` (case-insensitive).
fn number_without(text: &str, suffixes: &[&str], prefixes: &[&str]) -> Option<f32> {
    let mut rest = text.trim().to_lowercase();
    for suffix in suffixes {
        if let Some(r) = rest.strip_suffix(suffix) {
            rest = r.trim().to_string();
        }
    }
    for prefix in prefixes {
        if let Some(r) = rest.strip_prefix(prefix) {
            rest = r.trim().to_string();
        }
    }
    let number = rest.parse::<f32>().ok()?;
    number.is_finite().then_some(number)
}

#[cfg(test)]
mod tests;
