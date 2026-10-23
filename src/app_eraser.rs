//! The right-drag eraser (`plans/20261019.ControlSchemes.md`, C3): one sweep
//! removes every placed clip it crosses on the Tracks pane's lanes, every
//! interior automation point it crosses, and every Mixer cable it crosses,
//! as one undo step, with a status count when the button comes up. It is on
//! while `controls::current().eraser(..)` holds: the right button alone where
//! right-click deletes, Shift+right where right-click opens the menu. A
//! right-click is a sweep of length zero, so clicking and sweeping share
//! one path and one rule. The piano roll keeps its own note eraser, gated on
//! the same query.

use crate::ClipKind;
use crate::RouteTarget;
use crate::SlimphonicApp;
use eframe::egui;

/// A sweep in progress: where the pointer was last frame, what it removed,
/// and whether its first removal has opened the undo step the rest join.
pub(crate) struct EraserSweep {
    prev_pos: egui::Pos2,
    clips: usize,
    points: usize,
    cables: usize,
    undo_open: bool,
}

/// How far apart a stroke is sampled for hits, in points: a cable or a clip
/// sliver is never thinner than this on screen.
pub(crate) const STROKE_STEP: f32 = 4.0;

/// The points along `a`..`b` to hit-test, `b` included, `STROKE_STEP` apart;
/// a zero-length stroke (a click) is just `b`.
pub(crate) fn stroke_samples(a: egui::Pos2, b: egui::Pos2) -> Vec<egui::Pos2> {
    let len = a.distance(b);
    let n = (len / STROKE_STEP).ceil().max(1.0) as usize;
    (1..=n)
        .map(|k| a + (b - a) * (k as f32 / n as f32))
        .collect()
}

impl SlimphonicApp {
    /// Once per frame, before the panes draw: this frame's stroke segment
    /// (last frame's pointer to this one's) while the eraser is held, and
    /// the status line when it is released.
    pub(crate) fn update_eraser(&mut self, ctx: &egui::Context) {
        let (down, pos, mods) = ctx.input(|i| {
            (
                i.pointer.button_down(egui::PointerButton::Secondary),
                i.pointer.interact_pos(),
                i.modifiers,
            )
        });
        let active = crate::controls::current().eraser(down, &mods);
        self.eraser_stroke = None;
        match (self.eraser_sweep.as_mut(), active, pos) {
            (Some(sweep), true, Some(pos)) => {
                self.eraser_stroke = Some((sweep.prev_pos, pos));
                sweep.prev_pos = pos;
            }
            (None, true, Some(pos)) => {
                self.eraser_sweep = Some(EraserSweep {
                    prev_pos: pos,
                    clips: 0,
                    points: 0,
                    cables: 0,
                    undo_open: false,
                });
                self.eraser_stroke = Some((pos, pos));
            }
            (Some(_), false, _) | (Some(_), true, None) => {
                let sweep = self.eraser_sweep.take().expect("matched Some");
                if let Some(status) = sweep_status(sweep.clips, sweep.points, sweep.cables) {
                    self.status_message = Some(status);
                }
            }
            (None, false, _) | (None, true, None) => {}
        }
    }

    /// Whether this frame's stroke is a click, not a drag: a right-click on
    /// an automation clip's body removes the placement, a sweep only its
    /// points.
    pub(crate) fn eraser_stroke_is_click(&self) -> bool {
        self.eraser_stroke.is_some_and(|(a, b)| a.distance(b) < 1.0)
            && self.eraser_sweep.as_ref().is_some_and(|s| !s.undo_open)
    }

    /// Runs one removal as part of the current sweep: the first opens the
    /// undo step (`f` pushes it), the rest fold into it.
    fn erase_in_sweep(&mut self, f: impl FnOnce(&mut Self)) {
        let open = self.eraser_sweep.as_ref().is_some_and(|s| s.undo_open);
        if open {
            self.within_last_undo_step(f);
        } else {
            f(self);
            if let Some(sweep) = self.eraser_sweep.as_mut() {
                sweep.undo_open = true;
            }
        }
    }

    /// A placed clip the stroke crossed.
    pub(crate) fn erase_instance(&mut self, track_idx: usize, kind: ClipKind, instance_id: u64) {
        let exists = self.tracks.get(track_idx).is_some_and(|t| match kind {
            ClipKind::Midi => t.midi_instances.iter().any(|i| i.id == instance_id),
            ClipKind::Sample => t.sample_instances.iter().any(|i| i.id == instance_id),
            ClipKind::Automation => t.automation_instances.iter().any(|i| i.id == instance_id),
        });
        if !exists {
            return;
        }
        self.erase_in_sweep(|app| app.remove_clip_instance(track_idx, kind, instance_id));
        if let Some(sweep) = self.eraser_sweep.as_mut() {
            sweep.clips += 1;
        }
    }

    /// A right-click delete on a placement: the whole selection when it
    /// is one of two or more selected, else just it (a sweep goes through
    /// `erase_instance` and erases only what it crosses).
    pub(crate) fn erase_clip_or_selection(
        &mut self,
        track_idx: usize,
        kind: ClipKind,
        instance_id: u64,
    ) {
        let removed = self.remove_selection_if_member(track_idx, kind, instance_id);
        if removed == 0 {
            self.erase_instance(track_idx, kind, instance_id);
        } else if let Some(sweep) = self.eraser_sweep.as_mut() {
            sweep.clips += removed;
            sweep.undo_open = true;
        }
    }

    /// An interior automation point the stroke crossed (`clip_id`'s library
    /// clip, so every placement loses it, as the lane edit does).
    pub(crate) fn erase_automation_point(&mut self, clip_id: u64, point_id: u64) {
        let exists = self
            .automation_library
            .iter()
            .find(|c| c.id == clip_id)
            .is_some_and(|c| c.points.iter().any(|p| p.id == point_id));
        if !exists {
            return;
        }
        self.erase_in_sweep(|app| app.delete_automation_point(clip_id, point_id));
        if let Some(sweep) = self.eraser_sweep.as_mut() {
            sweep.points += 1;
        }
    }

    /// A Mixer cable the stroke crossed: the route goes, nothing else.
    pub(crate) fn erase_route(&mut self, source_id: u64, target: RouteTarget) {
        let exists = self
            .tracks
            .iter()
            .find(|t| t.id == source_id)
            .is_some_and(|t| t.route_targets.iter().any(|e| e.target == target));
        if !exists {
            return;
        }
        self.erase_in_sweep(|app| {
            app.push_app_undo();
            app.remove_route(source_id, target);
        });
        if let Some(sweep) = self.eraser_sweep.as_mut() {
            sweep.cables += 1;
        }
    }
}

/// "2 clips, 1 cable removed (Ctrl+Z undoes)"; `None` for an empty sweep.
pub(crate) fn sweep_status(clips: usize, points: usize, cables: usize) -> Option<String> {
    let mut parts = Vec::new();
    let plural = |n: usize, one: &str, many: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {many}")
        }
    };
    if clips > 0 {
        parts.push(plural(clips, "clip", "clips"));
    }
    if points > 0 {
        parts.push(plural(points, "automation point", "automation points"));
    }
    if cables > 0 {
        parts.push(plural(cables, "cable", "cables"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("{} removed (Ctrl+Z undoes)", parts.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stroke_is_sampled_every_few_points_and_a_click_once() {
        let a = egui::pos2(0.0, 0.0);
        let b = egui::pos2(10.0, 0.0);
        let s = stroke_samples(a, b);
        assert_eq!(s.len(), 3, "{s:?}");
        assert_eq!(*s.last().unwrap(), b);
        assert!(s
            .windows(2)
            .all(|w| w[0].distance(w[1]) <= STROKE_STEP + 1e-3));
        assert_eq!(stroke_samples(b, b), vec![b]);
    }

    #[test]
    fn the_status_counts_what_went() {
        assert_eq!(sweep_status(0, 0, 0), None);
        assert_eq!(
            sweep_status(2, 0, 1).as_deref(),
            Some("2 clips, 1 cable removed (Ctrl+Z undoes)")
        );
        assert_eq!(
            sweep_status(1, 3, 0).as_deref(),
            Some("1 clip, 3 automation points removed (Ctrl+Z undoes)")
        );
    }
}
