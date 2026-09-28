//! Per-editor-window undo of a plugin's parameter values: each
//! instrument or effect editor window keeps its own history of the edits
//! made in the panel it draws (a bundled plugin's panel or the generic
//! sliders), so Ctrl+Z there never reaches anything outside that window,
//! and the app-wide undo (`app_undo.rs`) never touches parameters.
//!
//! Edits are found by comparing every control's value before and after
//! the panel draws, keeping only controls the user has taken over this
//! pass (`EffectControl::is_automation_overridden`): automation writes
//! from the audio thread, which may land during the draw, only ever go
//! to controls that aren't overridden. A plugin's own native GUI is not
//! drawn by the panel, so its changes (adopted by `poll_plugin_params`)
//! never enter this history; such a plugin has its own undo.
//!
//! One entry per gesture: a drag from press to release, a click, a typed
//! value, a preset load, a run of scroll notches until it settles.

use std::sync::Arc;

use eframe::egui;

use crate::atomic_value::AtomicF32;

use crate::edit_history::{EditHistory, UndoStep};
use crate::effects::EffectControl;

/// How long after the last scroll-driven change a scroll gesture ends.
pub(crate) const SCROLL_SETTLE_SECS: f64 = 0.4;

/// Control index and value, for the controls one gesture changed.
type Values = Vec<(usize, f32)>;

#[derive(Default)]
pub(crate) struct ParamUndo {
    /// The plugin instance this history belongs to, by its first
    /// control's value cell: held, so a later plugin's cell can't reuse
    /// the address.
    owner: Option<Arc<AtomicF32>>,
    history: EditHistory<Values>,
    pending: Option<Pending>,
}

/// A gesture still in progress: each changed control's value before it.
struct Pending {
    before: Values,
    last_change: f64,
    scrolled: bool,
}

/// What the editor window's input says about the gesture this frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GestureInput {
    pub pointer_down: bool,
    pub scrolling: bool,
    /// A text field has the keyboard: a value typed there isn't done yet.
    pub typing: bool,
    pub now: f64,
}

impl GestureInput {
    /// This viewport's own input (`ctx` is the editor window's context).
    pub(crate) fn from_ctx(ctx: &egui::Context) -> Self {
        let typing = ctx.wants_keyboard_input();
        ctx.input(|i| Self {
            pointer_down: i.pointer.any_down(),
            scrolling: i.raw_scroll_delta != egui::Vec2::ZERO
                || i.smooth_scroll_delta != egui::Vec2::ZERO,
            typing,
            now: i.time,
        })
    }
}

impl ParamUndo {
    /// Ties the history to the plugin whose `controls` these are: a
    /// replaced instrument starts with an empty history.
    pub(crate) fn bind(&mut self, controls: &[EffectControl]) {
        let owner = controls.first().map(|c| c.value.clone());
        let same = match (&self.owner, &owner) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            *self = Self {
                owner,
                ..Self::default()
            };
        }
    }

    /// Every control's value, taken right before the panel draws.
    pub(crate) fn snapshot(controls: &[EffectControl]) -> Vec<f32> {
        controls.iter().map(|c| c.value.get()).collect()
    }

    /// Folds in whatever the panel changed since `before` and ends the
    /// gesture once the pointer is up (a scroll gesture once it settles).
    /// `true` while a scroll gesture waits to settle: repaint by then.
    pub(crate) fn observe(
        &mut self,
        before: &[f32],
        controls: &[EffectControl],
        input: GestureInput,
    ) -> bool {
        for (index, (control, &was)) in controls.iter().zip(before).enumerate() {
            if control.value.get() == was || !control.is_automation_overridden() {
                continue;
            }
            let pending = self.pending.get_or_insert_with(|| Pending {
                before: Vec::new(),
                last_change: input.now,
                scrolled: false,
            });
            if !pending.before.iter().any(|&(i, _)| i == index) {
                pending.before.push((index, was));
            }
            pending.last_change = input.now;
            pending.scrolled |= input.scrolling && !input.pointer_down;
        }
        let Some(pending) = &self.pending else {
            return false;
        };
        let settling = pending.scrolled && input.now - pending.last_change < SCROLL_SETTLE_SECS;
        if input.pointer_down || input.typing || settling {
            return settling;
        }
        self.commit(controls);
        false
    }

    /// Ends the gesture in progress as one entry, if it left anything
    /// changed.
    fn commit(&mut self, controls: &[EffectControl]) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let changed: Values = pending
            .before
            .into_iter()
            .filter(|&(i, was)| controls.get(i).is_some_and(|c| c.value.get() != was))
            .collect();
        if !changed.is_empty() {
            self.history.push(changed);
        }
    }

    pub(crate) fn can_undo(&self) -> bool {
        self.pending.is_some() || self.history.can_undo()
    }

    pub(crate) fn can_redo(&self) -> bool {
        self.pending.is_none() && self.history.can_redo()
    }

    /// Takes one step the editor's buttons or keys asked for.
    pub(crate) fn step(&mut self, step: UndoStep, controls: &[EffectControl]) -> bool {
        match step {
            UndoStep::Undo => self.undo(controls),
            UndoStep::Redo => self.redo(controls),
        }
    }

    /// Puts the last gesture's controls back. `false` with nothing to undo.
    pub(crate) fn undo(&mut self, controls: &[EffectControl]) -> bool {
        self.commit(controls);
        let Some(entry) = self.history.peek_undo() else {
            return false;
        };
        let current = read(entry, controls);
        match self.history.undo(current) {
            Some(values) => {
                write(&values, controls);
                true
            }
            None => false,
        }
    }

    /// Re-applies the last undone gesture. `false` with nothing to redo.
    pub(crate) fn redo(&mut self, controls: &[EffectControl]) -> bool {
        self.commit(controls);
        let Some(entry) = self.history.peek_redo() else {
            return false;
        };
        let current = read(entry, controls);
        match self.history.redo(current) {
            Some(values) => {
                write(&values, controls);
                true
            }
            None => false,
        }
    }
}

/// The current values of the controls `entry` names.
fn read(entry: &Values, controls: &[EffectControl]) -> Values {
    entry
        .iter()
        .filter_map(|&(i, _)| Some((i, controls.get(i)?.value.get())))
        .collect()
}

/// Writes `values` as a user edit: the plugin receives them the way it
/// receives a knob turn, and automation leaves them alone for this pass.
fn write(values: &Values, controls: &[EffectControl]) {
    for &(i, value) in values {
        if let Some(control) = controls.get(i) {
            crate::parameters::apply_user_edit(control, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controls(n: usize) -> Vec<EffectControl> {
        (0..n)
            .map(|i| {
                EffectControl::new(
                    format!("p{i}"),
                    Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
                    0.0,
                    1.0,
                    0.0,
                )
            })
            .collect()
    }

    fn values(controls: &[EffectControl]) -> Vec<f32> {
        ParamUndo::snapshot(controls)
    }

    fn up(now: f64) -> GestureInput {
        GestureInput {
            now,
            ..Default::default()
        }
    }

    fn down(now: f64) -> GestureInput {
        GestureInput {
            pointer_down: true,
            now,
            ..Default::default()
        }
    }

    /// One frame: the panel runs `edit` between the before snapshot and
    /// `observe`, as the editor window does.
    fn frame(
        undo: &mut ParamUndo,
        controls: &[EffectControl],
        input: GestureInput,
        edit: impl FnOnce(&[EffectControl]),
    ) -> bool {
        let before = ParamUndo::snapshot(controls);
        edit(controls);
        undo.observe(&before, controls, input)
    }

    #[test]
    fn a_drag_over_many_frames_is_one_entry() {
        let c = controls(2);
        let mut undo = ParamUndo::default();
        c[0].set_user_controlled(true);
        for (step, v) in [0.1, 0.2, 0.3, 0.4].into_iter().enumerate() {
            frame(&mut undo, &c, down(step as f64), |c| {
                crate::parameters::apply_user_edit(&c[0], v)
            });
        }
        c[0].set_user_controlled(false);
        frame(&mut undo, &c, up(5.0), |_| {});
        assert!(undo.undo(&c));
        assert_eq!(values(&c), vec![0.0, 0.0], "the whole drag, in one step");
        assert!(!undo.undo(&c), "nothing older");
        assert!(undo.redo(&c));
        assert_eq!(values(&c), vec![0.4, 0.0]);
    }

    #[test]
    fn two_clicks_are_two_entries() {
        let c = controls(2);
        let mut undo = ParamUndo::default();
        frame(&mut undo, &c, up(0.0), |c| {
            crate::parameters::apply_user_edit(&c[0], 1.0)
        });
        frame(&mut undo, &c, up(1.0), |c| {
            crate::parameters::apply_user_edit(&c[1], 1.0)
        });
        assert!(undo.undo(&c));
        assert_eq!(values(&c), vec![1.0, 0.0]);
        assert!(undo.undo(&c));
        assert_eq!(values(&c), vec![0.0, 0.0]);
    }

    #[test]
    fn a_preset_load_is_one_entry_over_every_control_it_changed() {
        let c = controls(3);
        let mut undo = ParamUndo::default();
        crate::parameters::apply_user_edit(&c[2], 0.5);
        let preset = crate::presets::PresetFile::new(
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            String::new(),
            "Lead".to_string(),
            String::new(),
            [("p0".to_string(), 0.7), ("p1".to_string(), 0.8)]
                .into_iter()
                .collect(),
        );
        frame(&mut undo, &c, up(0.0), |c| {
            crate::presets::apply_preset(&preset, c)
        });
        assert!(undo.undo(&c));
        assert_eq!(values(&c), vec![0.0, 0.0, 0.5], "untouched control kept");
        assert!(undo.redo(&c));
        assert_eq!(values(&c), vec![0.7, 0.8, 0.5]);
    }

    #[test]
    fn scroll_notches_merge_until_the_scroll_settles() {
        let c = controls(1);
        let mut undo = ParamUndo::default();
        let scroll = |now| GestureInput {
            scrolling: true,
            now,
            ..Default::default()
        };
        assert!(frame(&mut undo, &c, scroll(0.0), |c| {
            crate::parameters::apply_user_edit(&c[0], 0.1)
        }));
        assert!(frame(&mut undo, &c, scroll(0.1), |c| {
            crate::parameters::apply_user_edit(&c[0], 0.2)
        }));
        assert!(frame(&mut undo, &c, up(0.2), |_| {}), "still settling");
        assert!(!frame(&mut undo, &c, up(1.0), |_| {}));
        assert!(undo.undo(&c));
        assert_eq!(values(&c), vec![0.0]);
        assert!(!undo.can_undo());
    }

    #[test]
    fn changes_to_controls_the_user_does_not_hold_are_ignored() {
        // Automation (audio thread) writes only controls the user hasn't
        // taken over; such a write landing mid-draw is not an edit.
        let c = controls(2);
        let mut undo = ParamUndo::default();
        frame(&mut undo, &c, up(0.0), |c| c[1].value.set(0.9));
        assert!(!undo.can_undo());
    }

    #[test]
    fn undo_writes_as_a_user_edit_so_automation_leaves_it_alone() {
        let c = controls(1);
        let mut undo = ParamUndo::default();
        frame(&mut undo, &c, up(0.0), |c| {
            crate::parameters::apply_user_edit(&c[0], 0.6)
        });
        crate::automation_override::advance();
        assert!(!c[0].is_automation_overridden());
        assert!(undo.undo(&c));
        assert!(c[0].is_automation_overridden(), "latched like a knob turn");
    }

    #[test]
    fn a_change_that_returns_to_its_start_leaves_no_entry() {
        let c = controls(1);
        let mut undo = ParamUndo::default();
        frame(&mut undo, &c, down(0.0), |c| {
            crate::parameters::apply_user_edit(&c[0], 0.6)
        });
        frame(&mut undo, &c, down(0.1), |c| {
            crate::parameters::apply_user_edit(&c[0], 0.0)
        });
        frame(&mut undo, &c, up(0.2), |_| {});
        assert!(!undo.can_undo());
    }

    #[test]
    fn another_plugin_starts_a_fresh_history() {
        let c = controls(1);
        let mut undo = ParamUndo::default();
        undo.bind(&c);
        frame(&mut undo, &c, up(0.0), |c| {
            crate::parameters::apply_user_edit(&c[0], 0.6)
        });
        undo.bind(&c);
        assert!(undo.can_undo(), "same plugin keeps it");
        undo.bind(&controls(1));
        assert!(!undo.can_undo());
    }
}
