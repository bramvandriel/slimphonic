//! Undo of a plugin's parameter values: each instrument or effect editor
//! window keeps its own history of the edits made in the panel it draws (a
//! bundled plugin's panel or the generic sliders), so Ctrl+Z there never
//! reaches anything outside that window. A control drawn in the main window
//! (the MIDI and audio effects pane) is a step of the app-wide undo instead
//! (`app_undo.rs`, `with_main_window_edits`).
//!
//! Undo comes with the control, like automation: every user edit goes
//! through `parameters::apply_edit`, which reports the control and its
//! value before the write to the draw's `EditScope`. A window (or the main
//! window, `SlimphonicApp::with_main_window_edits`) opens a scope around
//! what it draws and hands the edits to its history (`ParamUndo::absorb`,
//! or `Gesture` for the app undo), so a widget never names its history and
//! the same control undoes where it is drawn. Automation and a hardware
//! controller (`apply_edit(.., false)`) are not user edits and are never
//! reported. A plugin's own native GUI is not drawn by the panel, so its
//! changes (adopted by `poll_plugin_params`) never enter this history; such
//! a plugin has its own undo.
//!
//! One entry per gesture: a drag from press to release, a click, a typed
//! value, a preset load, a run of scroll notches until it settles. A
//! preset load that also loaded the plugin's `clap.state` keeps the state
//! it replaced in its entry (`record_state_before`), so undo puts back
//! what the params alone can't (a Luthier slider's detached flag). The
//! preset bar's own state (the shown name) rides in the same entry
//! (`record_bar_before`), so undo of a load takes the name back with it.

use std::sync::Arc;

use eframe::egui;

use crate::atomic_value::AtomicF32;

use crate::edit_history::{EditHistory, UndoStep};
use crate::effects::EffectControl;
use crate::ui::preset_ui::BarSnapshot;

/// How long after the last scroll-driven change a scroll gesture ends.
pub(crate) const SCROLL_SETTLE_SECS: f64 = 0.4;

/// One control a draw edited, with its value before the first edit.
pub(crate) struct Edit {
    cell: Arc<AtomicF32>,
    before: f32,
}

impl Edit {
    /// Whether the control no longer holds the value it started from.
    pub(crate) fn changed(&self) -> bool {
        self.cell.get() != self.before
    }

    /// The control's cell, to find it in the session.
    pub(crate) fn cell(&self) -> &Arc<AtomicF32> {
        &self.cell
    }

    pub(crate) fn before(&self) -> f32 {
        self.before
    }

    fn index_in(&self, controls: &[EffectControl]) -> Option<usize> {
        controls
            .iter()
            .position(|c| Arc::ptr_eq(&c.value, &self.cell))
    }
}

thread_local! {
    /// The edits of the draw in progress, `None` outside any `EditScope`.
    static EDITS: std::cell::RefCell<Option<Vec<Edit>>> = const { std::cell::RefCell::new(None) };
}

/// Collects the user edits made while it lives (`parameters::apply_edit`
/// reports each through `note_edit`); a scope inside another shadows it.
pub(crate) struct EditScope {
    outer: Option<Vec<Edit>>,
}

impl EditScope {
    pub(crate) fn enter() -> Self {
        Self {
            outer: EDITS.replace(Some(Vec::new())),
        }
    }

    /// Ends the scope and returns what was edited in it. Dropping a scope
    /// instead discards the edits (an undo's own writes are no new edit).
    pub(crate) fn finish(self) -> Vec<Edit> {
        EDITS.take().unwrap_or_default()
    }
}

impl Drop for EditScope {
    fn drop(&mut self) {
        EDITS.set(self.outer.take());
    }
}

/// `control` is about to change from `before`: the innermost scope keeps
/// the first such value per control.
pub(crate) fn note_edit(control: &EffectControl, before: f32) {
    EDITS.with_borrow_mut(|scope| {
        let Some(edits) = scope else { return };
        if !edits.iter().any(|e| Arc::ptr_eq(&e.cell, &control.value)) {
            edits.push(Edit {
                cell: control.value.clone(),
                before,
            });
        }
    });
}

/// How a gesture stands this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Phase {
    /// The pointer is down or a value is being typed.
    Held,
    /// Scroll notches, waiting for the last to settle: repaint by then.
    Settling,
    Over,
}

/// The controls one gesture has changed so far, each with its value
/// before. Shared by an editor window's history and the main window's
/// app-undo step.
#[derive(Default)]
pub(crate) struct Gesture {
    before: Vec<Edit>,
    last_change: f64,
    scrolled: bool,
}

impl Gesture {
    /// Notes activity at `now` without an edit (a state load).
    fn touch(&mut self, now: f64) {
        self.last_change = now;
    }

    /// Folds in this frame's `edits`, keeping each control's first value.
    pub(crate) fn fold(&mut self, edits: Vec<Edit>, input: GestureInput) {
        for edit in edits {
            if !self.before.iter().any(|e| Arc::ptr_eq(&e.cell, &edit.cell)) {
                self.before.push(edit);
            }
            self.touch(input.now);
            self.scrolled |= input.scrolling && !input.pointer_down;
        }
    }

    pub(crate) fn phase(&self, input: GestureInput) -> Phase {
        if self.scrolled && input.now - self.last_change < SCROLL_SETTLE_SECS {
            Phase::Settling
        } else if input.pointer_down || input.typing {
            Phase::Held
        } else {
            Phase::Over
        }
    }

    /// The controls the gesture left changed.
    pub(crate) fn into_changed(self) -> impl Iterator<Item = Edit> {
        self.before.into_iter().filter(Edit::changed)
    }
}

/// Control index and value, for the controls one gesture changed.
type Values = Vec<(usize, f32)>;

/// One history entry: the values a gesture changed and, for a state load,
/// the plugin's whole state before it.
#[derive(Clone, Default)]
struct Entry {
    values: Values,
    state: Option<Arc<Vec<u8>>>,
    /// The preset bar before a load or Init, if the gesture was one.
    bar: Option<BarSnapshot>,
}

/// A plugin's `clap.state`, through its main-thread half (never an audio
/// lock): what undo needs to put a replaced state back.
pub(crate) trait StateAccess {
    /// The current state, with pending param changes delivered first.
    fn save_state(&self) -> Option<Vec<u8>>;
    /// Loads `bytes`; `false` if the plugin rejected it.
    fn load_state(&self, bytes: &[u8]) -> bool;
    /// Counts a load the user asked for as an unsaved change of the
    /// plugin's state (its dirty epoch, `PluginReadouts::
    /// mark_state_dirty`), which its params alone may not show.
    fn note_user_state_load(&self) {}
    /// The preset bar's state in this editor window, for an undo entry
    /// that holds one.
    fn bar_snapshot(&self) -> BarSnapshot {
        BarSnapshot::default()
    }
    /// Puts the preset bar's state back.
    fn restore_bar(&self, _snapshot: &BarSnapshot) {}
}

/// Loads `bytes` as a user edit: every control is latched first, so an
/// automation pass can't overwrite what the load set (the same order
/// `parameters::apply_user_edit` keeps for one control).
pub(crate) fn load_state_as_user_edit(
    access: &dyn StateAccess,
    bytes: &[u8],
    controls: &[EffectControl],
) -> bool {
    for control in controls {
        control.latch_automation_override();
    }
    let loaded = access.load_state(bytes);
    if loaded {
        access.note_user_state_load();
    }
    loaded
}

#[derive(Default)]
pub(crate) struct ParamUndo {
    /// The plugin instance this history belongs to, by its first
    /// control's value cell: held, so a later plugin's cell can't reuse
    /// the address.
    owner: Option<Arc<AtomicF32>>,
    history: EditHistory<Entry>,
    pending: Option<Pending>,
    /// Entries pushed so far, so a window can tell this history gained one.
    pushed: u64,
}

/// A gesture still in progress: each changed control's value before it,
/// and the plugin's state before it if the gesture loaded one.
#[derive(Default)]
struct Pending {
    gesture: Gesture,
    state_before: Option<Vec<u8>>,
    bar_before: Option<BarSnapshot>,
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
        let typing = ctx.egui_wants_keyboard_input();
        ctx.input(|i| Self {
            pointer_down: i.pointer.any_down(),
            scrolling: crate::ui::widgets::raw_scroll_delta(i) != egui::Vec2::ZERO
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

    /// Folds in the `edits` the panel made this frame (from its
    /// `EditScope`) and ends the gesture once the pointer is up (a scroll
    /// gesture once it settles). `true` while a scroll gesture waits to
    /// settle: repaint by then.
    pub(crate) fn absorb(
        &mut self,
        edits: Vec<Edit>,
        controls: &[EffectControl],
        input: GestureInput,
    ) -> bool {
        let mut edits = edits;
        edits.retain(|e| e.index_in(controls).is_some());
        if !edits.is_empty() {
            self.pending
                .get_or_insert_with(Pending::default)
                .gesture
                .fold(edits, input);
        }
        let Some(pending) = &self.pending else {
            return false;
        };
        match pending.gesture.phase(input) {
            Phase::Settling => true,
            Phase::Held => false,
            Phase::Over => {
                self.commit(controls);
                false
            }
        }
    }

    /// The gesture in progress (one starts if none is) loaded the plugin's
    /// state over `before`: its entry restores that state on undo, even if
    /// no param value changed. Call before `absorb` in the same frame;
    /// only a gesture's first state counts.
    pub(crate) fn record_state_before(&mut self, before: Vec<u8>, now: f64) {
        let pending = self.pending_at(now);
        pending.state_before.get_or_insert(before);
    }

    /// The gesture in progress (one starts if none is) changed the preset
    /// bar from `before`: its entry puts that back on undo. Only a
    /// gesture's first counts.
    pub(crate) fn record_bar_before(&mut self, before: BarSnapshot, now: f64) {
        let pending = self.pending_at(now);
        pending.bar_before.get_or_insert(before);
    }

    fn pending_at(&mut self, now: f64) -> &mut Pending {
        let pending = self.pending.get_or_insert_with(Pending::default);
        pending.gesture.touch(now);
        pending
    }

    /// Ends the gesture in progress as one entry, if it left anything
    /// changed.
    fn commit(&mut self, controls: &[EffectControl]) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let changed: Values = pending
            .gesture
            .into_changed()
            .filter_map(|e| Some((e.index_in(controls)?, e.before)))
            .collect();
        if !changed.is_empty() || pending.state_before.is_some() || pending.bar_before.is_some() {
            self.history.push(Entry {
                values: changed,
                state: pending.state_before.map(Arc::new),
                bar: pending.bar_before,
            });
            self.pushed += 1;
        }
    }

    /// A burst of moves from outside the panel (a linked CC) starts one entry
    /// holding control `index`'s value `was`; `pushed()` afterwards tells
    /// `extend_burst` the entry is still the newest.
    pub(crate) fn begin_burst(&mut self, controls: &[EffectControl], index: usize, was: f32) {
        self.bind(controls);
        self.commit(controls);
        self.history.push(Entry {
            values: vec![(index, was)],
            ..Entry::default()
        });
        self.pushed += 1;
    }

    /// Adds a second control's value to the burst's entry, if that entry is
    /// still the newest (`pushed` is what `pushed()` read after `begin_burst`).
    pub(crate) fn extend_burst(&mut self, pushed: u64, index: usize, was: f32) -> bool {
        if self.pushed != pushed || self.pending.is_some() {
            return false;
        }
        let Some(entry) = self.history.last_mut() else {
            return false;
        };
        if !entry.values.iter().any(|&(i, _)| i == index) {
            entry.values.push((index, was));
        }
        true
    }

    /// One frame as the editor window runs it: `draw` inside an `EditScope`,
    /// whose edits this history then absorbs.
    #[cfg(test)]
    pub(crate) fn frame(
        &mut self,
        controls: &[EffectControl],
        input: GestureInput,
        draw: impl FnOnce(),
    ) -> bool {
        let scope = EditScope::enter();
        draw();
        self.absorb(scope.finish(), controls, input)
    }

    /// How many entries this history has gained in all.
    pub(crate) fn pushed(&self) -> u64 {
        self.pushed
    }

    pub(crate) fn can_undo(&self) -> bool {
        self.pending.is_some() || self.history.can_undo()
    }

    pub(crate) fn can_redo(&self) -> bool {
        self.pending.is_none() && self.history.can_redo()
    }

    /// Takes one step the editor's buttons or keys asked for. `state`
    /// reaches the plugin's `clap.state` for an entry that holds one;
    /// without it such an entry restores its values only.
    pub(crate) fn step(
        &mut self,
        step: UndoStep,
        controls: &[EffectControl],
        state: Option<&dyn StateAccess>,
    ) -> bool {
        match step {
            UndoStep::Undo => self.undo(controls, state),
            UndoStep::Redo => self.redo(controls, state),
        }
    }

    /// Puts the last gesture's controls (and state) back. `false` with
    /// nothing to undo.
    pub(crate) fn undo(
        &mut self,
        controls: &[EffectControl],
        state: Option<&dyn StateAccess>,
    ) -> bool {
        self.commit(controls);
        let Some(entry) = self.history.peek_undo() else {
            return false;
        };
        let current = read(entry, controls, state);
        match self.history.undo(current) {
            Some(entry) => {
                write(&entry, controls, state);
                true
            }
            None => false,
        }
    }

    /// Re-applies the last undone gesture. `false` with nothing to redo.
    pub(crate) fn redo(
        &mut self,
        controls: &[EffectControl],
        state: Option<&dyn StateAccess>,
    ) -> bool {
        self.commit(controls);
        let Some(entry) = self.history.peek_redo() else {
            return false;
        };
        let current = read(entry, controls, state);
        match self.history.redo(current) {
            Some(entry) => {
                write(&entry, controls, state);
                true
            }
            None => false,
        }
    }
}

/// The current values of the controls `entry` names, and the current
/// state if `entry` holds one.
fn read(entry: &Entry, controls: &[EffectControl], state: Option<&dyn StateAccess>) -> Entry {
    Entry {
        values: entry
            .values
            .iter()
            .filter_map(|&(i, _)| Some((i, controls.get(i)?.value.get())))
            .collect(),
        state: entry
            .state
            .as_ref()
            .and_then(|_| state?.save_state())
            .map(Arc::new),
        bar: entry.bar.as_ref().and_then(|_| Some(state?.bar_snapshot())),
    }
}

/// Restores `entry`: its state first (which re-reads every control), then
/// its values as a user edit, so the plugin receives them the way it
/// receives a knob turn and automation leaves them alone for this pass.
fn write(entry: &Entry, controls: &[EffectControl], state: Option<&dyn StateAccess>) {
    // Dropped unread: an undo's own writes are not a new edit.
    let _undo_is_no_edit = EditScope::enter();
    if let (Some(bytes), Some(access)) = (&entry.state, state) {
        load_state_as_user_edit(access, bytes, controls);
    }
    if let (Some(bar), Some(access)) = (&entry.bar, state) {
        access.restore_bar(bar);
    }
    for &(i, value) in &entry.values {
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
        controls.iter().map(|c| c.value.get()).collect()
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

    /// One frame: the panel runs `edit` inside an `EditScope` that the
    /// history then absorbs, as the editor window does.
    fn frame(
        undo: &mut ParamUndo,
        controls: &[EffectControl],
        input: GestureInput,
        edit: impl FnOnce(&[EffectControl]),
    ) -> bool {
        undo.frame(controls, input, || edit(controls))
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
        assert!(undo.undo(&c, None));
        assert_eq!(values(&c), vec![0.0, 0.0], "the whole drag, in one step");
        assert!(!undo.undo(&c, None), "nothing older");
        assert!(undo.redo(&c, None));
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
        assert!(undo.undo(&c, None));
        assert_eq!(values(&c), vec![1.0, 0.0]);
        assert!(undo.undo(&c, None));
        assert_eq!(values(&c), vec![0.0, 0.0]);
    }

    #[test]
    fn a_preset_load_is_still_one_undo_step() {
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
        assert!(undo.undo(&c, None));
        assert_eq!(values(&c), vec![0.0, 0.0, 0.5], "untouched control kept");
        assert!(undo.redo(&c, None));
        assert_eq!(values(&c), vec![0.7, 0.8, 0.5]);
    }

    /// A plugin state that is just bytes.
    struct FakeState(std::cell::RefCell<Vec<u8>>);

    impl StateAccess for FakeState {
        fn save_state(&self) -> Option<Vec<u8>> {
            Some(self.0.borrow().clone())
        }
        fn load_state(&self, bytes: &[u8]) -> bool {
            *self.0.borrow_mut() = bytes.to_vec();
            true
        }
    }

    #[test]
    fn a_state_load_is_an_entry_even_when_no_value_changed() {
        let c = controls(1);
        let mut undo = ParamUndo::default();
        let state = FakeState(std::cell::RefCell::new(b"new".to_vec()));
        undo.record_state_before(b"old".to_vec(), 0.0);
        frame(&mut undo, &c, up(0.0), |_| {});
        assert!(undo.undo(&c, Some(&state)));
        assert_eq!(*state.0.borrow(), b"old");
        assert!(undo.redo(&c, Some(&state)));
        assert_eq!(*state.0.borrow(), b"new");
    }

    #[test]
    fn a_scroll_burst_is_one_undo_step() {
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
        assert!(undo.undo(&c, None));
        assert_eq!(values(&c), vec![0.0]);
        assert!(!undo.can_undo());
    }

    #[test]
    fn a_typed_value_is_one_undo_step() {
        let c = controls(1);
        let mut undo = ParamUndo::default();
        let typing = |now| GestureInput {
            typing: true,
            now,
            ..Default::default()
        };
        frame(&mut undo, &c, typing(0.0), |c| {
            crate::parameters::apply_user_edit(&c[0], 0.1)
        });
        frame(&mut undo, &c, typing(1.0), |c| {
            crate::parameters::apply_user_edit(&c[0], 0.25)
        });
        assert_eq!(undo.pushed(), 0, "the field still has the keyboard");
        frame(&mut undo, &c, up(2.0), |_| {});
        assert_eq!(undo.pushed(), 1);
        assert!(undo.undo(&c, None));
        assert_eq!(values(&c), vec![0.0]);
    }

    #[test]
    fn a_hardware_controller_move_keeps_its_current_undo_behaviour() {
        // A linked controller's move is no user edit of a draw: the scope never hears of it
        // (`app_midi_links.rs` records it as a burst of its own).
        let c = controls(1);
        let mut undo = ParamUndo::default();
        frame(&mut undo, &c, up(0.0), |c| {
            crate::parameters::apply_edit(&c[0], 0.5, false)
        });
        assert!(!undo.can_undo());
        assert_eq!(values(&c), vec![0.5]);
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
    fn an_undo_inside_a_scope_is_not_recorded_as_an_edit() {
        let c = controls(1);
        let mut undo = ParamUndo::default();
        frame(&mut undo, &c, up(0.0), |c| {
            crate::parameters::apply_user_edit(&c[0], 0.6)
        });
        let scope = EditScope::enter();
        assert!(undo.undo(&c, None));
        assert!(scope.finish().is_empty());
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
        assert!(undo.undo(&c, None));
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
