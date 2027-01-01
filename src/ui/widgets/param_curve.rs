//! A free-drawn curve stored as plugin params: a point count plus one
//! (time, value, tension) triple of params per slot. The Saturation's
//! Custom curve and the Wummsgeber's shape are both this; each names its
//! params and its own sanitize, and draws its own frame around the editor.

use eframe::egui;

use crate::automation::AutomationPoint;
use crate::effects::EffectControl;
use crate::parameters;
use crate::ui::automation_ui::{edit_curve_points, CurveEditRules, CurveMapping};

/// A plugin's own curve sanitize: raw (time, value, tension) slots into
/// the points it plays; returns how many.
type Sanitize<const N: usize> = fn(&[(f32, f32, f32)], &mut [curve::CurvePoint; N]) -> usize;

/// The plugin's curve params, at most `N` slots, in slot order.
pub(crate) struct ParamCurve<'a, const N: usize> {
    count: &'a EffectControl,
    slots: Vec<[&'a EffectControl; 3]>,
    min_points: usize,
    /// The plugin's own sanitize, so the editor shows exactly what plays.
    sanitize: Sanitize<N>,
}

impl<'a, const N: usize> ParamCurve<'a, N> {
    /// Finds the count param `count_name` and, for slot `n` in `1..=N`,
    /// the three params "`slot_prefix` n `field`" for each of `fields`;
    /// `None` if any is missing.
    pub(crate) fn find(
        controls: &'a [EffectControl],
        count_name: &str,
        slot_prefix: &str,
        fields: [&str; 3],
        min_points: usize,
        sanitize: Sanitize<N>,
    ) -> Option<Self> {
        let find = |name: &str| controls.iter().find(|c| c.has_name(name));
        let count = find(count_name)?;
        let slots = (1..=N)
            .map(|n| {
                let field = |i: usize| find(&format!("{slot_prefix} {n} {}", fields[i]));
                Some([field(0)?, field(1)?, field(2)?])
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            count,
            slots,
            min_points,
            sanitize,
        })
    }

    /// The count param and every slot param.
    pub(crate) fn all(&self) -> impl Iterator<Item = &'a EffectControl> + '_ {
        std::iter::once(self.count).chain(self.slots.iter().flatten().copied())
    }

    /// The curve exactly as the plugin plays it (its sanitize), as
    /// editable points whose ids are their slots.
    pub(crate) fn read(&self) -> Vec<AutomationPoint> {
        // not the primitive: the curve is dragged and written back from what this reads
        let count = (self.count.value.get().round() as usize).clamp(self.min_points, N);
        let raw: Vec<(f32, f32, f32)> = self.slots[..count]
            .iter()
            // not the primitive: the same set values, slot by slot
            .map(|[t, v, k]| (t.value.get(), v.value.get(), k.value.get()))
            .collect();
        let mut out = [curve::CurvePoint {
            id: 0,
            time: 0.0,
            value: 0.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        }; N];
        let n = (self.sanitize)(&raw, &mut out);
        out[..n]
            .iter()
            .map(|p| AutomationPoint {
                id: p.id,
                time_beats: p.time,
                value: p.value,
                tension: p.tension,
            })
            .collect()
    }

    /// Hands every slot value that differs between `before` and `after`
    /// to `write`, slot by slot. The count goes last when the curve grows
    /// and first when it shrinks, so the plugin never plays a slot that
    /// isn't filled in yet.
    pub(crate) fn write_changes(
        &self,
        before: &[AutomationPoint],
        after: &[AutomationPoint],
        write: &mut impl FnMut(&EffectControl, f32),
    ) {
        let count = after.len().min(self.slots.len());
        if count < before.len() {
            write(self.count, count as f32);
        }
        for (slot, point) in after.iter().take(count).enumerate() {
            let old = before.get(slot);
            let [time, value, tension] = self.slots[slot];
            for (ctrl, new, old) in [
                (time, point.time_beats, old.map(|p| p.time_beats)),
                (value, point.value, old.map(|p| p.value)),
                (tension, point.tension, old.map(|p| p.tension)),
            ] {
                if old != Some(new) {
                    write(ctrl, new);
                }
            }
        }
        if count > before.len() {
            write(self.count, count as f32);
        }
    }
}

/// Edits `curve` in `rect` with the automation clip editor's gestures
/// (`edit_curve_points`). Every edit lands on the plugin's params as a
/// user edit, and a drag holds the params it moves user-controlled until
/// release, like a knob. Returns the grid's response and the points as
/// they now are, for the caller to paint.
pub(crate) fn edit_param_curve<const N: usize>(
    ui: &mut egui::Ui,
    id: egui::Id,
    rect: egui::Rect,
    curve: &ParamCurve<'_, N>,
    mapping: &CurveMapping,
    rules: &CurveEditRules,
) -> (egui::Response, Vec<AutomationPoint>) {
    let before = curve.read();
    let mut points = before.clone();
    let result = edit_curve_points(ui, id, rect, &mut points, mapping, rules, &mut |_| {});

    // The params this drag set user-controlled, by name, until release.
    let held_key = id.with("user_controlled");
    let mut held: Vec<String> = ui.memory(|m| m.data.get_temp(held_key)).unwrap_or_default();
    let dragging = result.response.dragged_by(egui::PointerButton::Primary);
    curve.write_changes(&before, &points, &mut |ctrl, value| {
        if dragging && !held.iter().any(|h| **h == *ctrl.name()) {
            ctrl.set_user_controlled(true);
            held.push(ctrl.name().to_string());
        }
        // not the primitive: one drag on the curve writes several params
        parameters::apply_user_edit(ctrl, value);
    });
    if !ui.input(|i| i.pointer.primary_down()) {
        for ctrl in curve
            .all()
            .filter(|c| held.iter().any(|h| **h == *c.name()))
        {
            ctrl.set_user_controlled(false);
        }
        held.clear();
    }
    ui.memory_mut(|m| m.data.insert_temp(held_key, held));
    (result.response, points)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atomic_value::AtomicF32;
    use std::sync::Arc;

    const N: usize = 4;

    fn sanitize(raw: &[(f32, f32, f32)], out: &mut [curve::CurvePoint; N]) -> usize {
        for (i, &(time, value, tension)) in raw.iter().enumerate() {
            out[i] = curve::CurvePoint {
                id: i as u64,
                time,
                value,
                tension,
                kind: curve::PointKind::Smooth,
            };
        }
        raw.len()
    }

    fn controls() -> Vec<EffectControl> {
        let control =
            |name: String| EffectControl::new(name, Arc::new(AtomicF32::new(0.0)), -1.0, 1.0, 0.0);
        let mut c = vec![control("Points".to_string())];
        for n in 1..=N {
            for field in ["In", "Out", "Tension"] {
                c.push(control(format!("Point {n} {field}")));
            }
        }
        c
    }

    fn point(id: u64, time_beats: f32, value: f32) -> AutomationPoint {
        AutomationPoint {
            id,
            time_beats,
            value,
            tension: 0.0,
        }
    }

    fn writes(
        curve: &ParamCurve<'_, N>,
        before: &[AutomationPoint],
        after: &[AutomationPoint],
    ) -> Vec<String> {
        let mut names = Vec::new();
        curve.write_changes(before, after, &mut |ctrl, _| {
            names.push(ctrl.name().to_string())
        });
        names
    }

    /// The count is written after the new slot when the curve grows, and
    /// before anything when it shrinks: the plugin never plays a slot
    /// that isn't filled in.
    #[test]
    fn the_count_is_written_last_on_growth_and_first_on_shrink() {
        let c = controls();
        let curve =
            ParamCurve::<N>::find(&c, "Points", "Point", ["In", "Out", "Tension"], 2, sanitize)
                .unwrap();
        let two = [point(0, -1.0, -1.0), point(1, 1.0, 1.0)];
        let three = [point(0, -1.0, -1.0), point(1, 0.0, 0.5), point(2, 1.0, 1.0)];
        assert_eq!(
            writes(&curve, &two, &three),
            [
                "Point 2 In",
                "Point 2 Out",
                "Point 3 In",
                "Point 3 Out",
                "Point 3 Tension",
                "Points"
            ]
        );
        assert_eq!(
            writes(&curve, &three, &two),
            ["Points", "Point 2 In", "Point 2 Out"]
        );
    }

    #[test]
    fn a_missing_param_finds_nothing() {
        let c = controls();
        assert!(
            ParamCurve::<N>::find(&c, "Points", "Point", ["In", "Out", "Gone"], 2, sanitize)
                .is_none()
        );
    }
}
