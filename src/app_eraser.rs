//! The right-drag eraser (`plans/20261019.ControlSchemes.md`, C3): one sweep
//! removes every placed clip it crosses on the Tracks pane's lanes, every
//! interior automation point it crosses, and every Mixer cable it crosses,
//! as one undo step, with a status count when the button comes up. It is on
//! while `controls::current().eraser(..)` holds: the right button alone where
//! right-click deletes, Shift+right where right-click opens the menu. A
//! right-click is a sweep of length zero, so clicking and sweeping share
//! one path and one rule. The piano roll keeps its own note eraser, gated on
//! the same query.

use crate::lane_owner::LaneOwner;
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
    /// No stroke frame has been handed out yet but the first.
    first_frame: bool,
    /// The press began on a clip handle (a reset, not an erase): the sweep removes nothing.
    suppressed: bool,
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
                sweep.first_frame = false;
            }
            (None, true, Some(pos)) => {
                self.eraser_sweep = Some(EraserSweep {
                    prev_pos: pos,
                    clips: 0,
                    points: 0,
                    cables: 0,
                    undo_open: false,
                    first_frame: true,
                    suppressed: false,
                });
                self.eraser_stroke = Some((pos, pos));
            }
            (Some(_), false, _) | (Some(_), true, None) => {
                let sweep = self.eraser_sweep.take().expect("matched Some");
                let undo =
                    crate::actions::chord_texts(ctx, crate::actions::Action::Undo).join(" / ");
                if let Some(status) = sweep_status(sweep.clips, sweep.points, sweep.cables, &undo) {
                    self.status.info(status);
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

    /// Whether this frame's stroke is the sweep's first (the press itself).
    pub(crate) fn eraser_stroke_is_first(&self) -> bool {
        self.eraser_stroke.is_some() && self.eraser_sweep.as_ref().is_some_and(|s| s.first_frame)
    }

    /// The press began on a clip handle: it resets that handle, and this sweep erases
    /// nothing, wherever the pointer goes before the button comes up.
    pub(crate) fn suppress_eraser(&mut self) {
        if let Some(sweep) = self.eraser_sweep.as_mut() {
            sweep.suppressed = true;
        }
    }

    fn eraser_suppressed(&self) -> bool {
        self.eraser_sweep.as_ref().is_some_and(|s| s.suppressed)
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
    pub(crate) fn erase_instance(&mut self, owner: &LaneOwner, kind: ClipKind, instance_id: u64) {
        let exists = match (kind, owner.track_idx().and_then(|i| self.tracks.get(i))) {
            (ClipKind::Midi, Some(t)) => t.midi_instances.iter().any(|i| i.id == instance_id),
            (ClipKind::Sample, Some(t)) => t.sample_instances.iter().any(|i| i.id == instance_id),
            (ClipKind::Automation, _) => self
                .automation_instances_of(owner)
                .is_some_and(|l| l.iter().any(|i| i.id == instance_id)),
            _ => false,
        };
        if !exists || self.eraser_suppressed() {
            return;
        }
        self.erase_in_sweep(|app| app.remove_clip_instance(owner, kind, instance_id));
        self.prune_clip_selection();
        if let Some(sweep) = self.eraser_sweep.as_mut() {
            sweep.clips += 1;
        }
    }

    /// An interior automation point the stroke crossed (`clip_id`'s library
    /// clip, so every placement loses it, as the lane edit does).
    pub(crate) fn erase_automation_point(&mut self, clip_id: u64, point_id: u64) {
        let exists = self
            .automation_library
            .iter()
            .find(|c| c.id == clip_id)
            .is_some_and(|c| c.editable_points().iter().any(|p| p.id == point_id));
        if !exists
            || self.eraser_suppressed()
            || self.refuse_clip_edit(crate::ClipRef::Automation(clip_id))
        {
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
        if !exists
            || self.eraser_suppressed()
            || self.refuse_if_held(crate::project::pieces::PieceName::Sound(source_id))
        {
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

/// "2 clips, 1 cable removed (Ctrl+Z undoes)", `undo` being the Undo key's text; `None` for an
/// empty sweep.
pub(crate) fn sweep_status(
    clips: usize,
    points: usize,
    cables: usize,
    undo: &str,
) -> Option<String> {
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
        Some(format!("{} removed ({undo} undoes)", parts.join(", ")))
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
        assert_eq!(sweep_status(0, 0, 0, "Ctrl+Z"), None);
        assert_eq!(
            sweep_status(2, 0, 1, "Ctrl+Z").as_deref(),
            Some("2 clips, 1 cable removed (Ctrl+Z undoes)")
        );
        assert_eq!(
            sweep_status(1, 3, 0, "Ctrl+Z").as_deref(),
            Some("1 clip, 3 automation points removed (Ctrl+Z undoes)")
        );
    }
}
