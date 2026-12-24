//! One uniform way to discover, address and read/write every
//! automatable value: the DAW's own track Volume/Pan and any parameter
//! inside a hosted CLAP/VST3 plugin are all `PluginParam(owner, index)`
//! over an `effects::EffectControl`. `list_parameters` discovers;
//! `audio::mix_callback` writes on the audio thread. Values stay in each
//! parameter's native range (the hand-rolled hosts don't normalize); an
//! automation curve's 0..100 % is the knob's travel, mapped through the
//! control's `taper::Taper`.
//! `PluginParam` addresses by index into the owner's control list,
//! stable for a loaded instance; `project.rs` persists it by identity
//! (slot id, plugin id, the control's stable id).

use std::sync::{Arc, Weak};

use crate::taper::Taper;
use crate::{atomic_value, effects, ui, InstrumentSlot, Track};

/// Which plugin instance a parameter lives on; format-agnostic.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum ParameterOwner {
    /// A track's own knobs: Volume, Pan, Input gain, Input pan (`strip`).
    TrackStrip(u64 /* track id */),
    /// A track's own instrument slot.
    Instrument(u64 /* track id */),
    /// One of a track's insert slots, by stable `EffectSlot::id`.
    TrackEffect(u64 /* track id */, u64 /* EffectSlot::id */),
    /// One of Master's own insert-effect-chain slots.
    MasterEffect(u64 /* EffectSlot::id */),
}

impl ParameterOwner {
    /// The owning track, `None` for `MasterEffect`.
    pub(crate) fn track_id(&self) -> Option<u64> {
        match self {
            ParameterOwner::TrackStrip(id)
            | ParameterOwner::Instrument(id)
            | ParameterOwner::TrackEffect(id, _) => Some(*id),
            ParameterOwner::MasterEffect(_) => None,
        }
    }

    /// The song piece the parameter is part of: its track's Sound, or the Master.
    pub(crate) fn piece(&self) -> crate::project::pieces::PieceName {
        match self.track_id() {
            Some(id) => crate::project::pieces::PieceName::Sound(id),
            None => crate::project::pieces::PieceName::Master,
        }
    }

    /// The effect slot, `None` for a strip or an instrument.
    pub(crate) fn slot_id(&self) -> Option<u64> {
        match self {
            ParameterOwner::TrackEffect(_, slot) | ParameterOwner::MasterEffect(slot) => {
                Some(*slot)
            }
            ParameterOwner::TrackStrip(_) | ParameterOwner::Instrument(_) => None,
        }
    }
}

/// One automatable parameter anywhere in the session.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum ParameterId {
    PluginParam(ParameterOwner, usize),
}

/// How a `Parameter`'s live value is read/written.
enum ParameterAccessor {
    PluginParam(Arc<atomic_value::AtomicF32>),
}

impl ParameterAccessor {
    fn get(&self) -> f32 {
        let ParameterAccessor::PluginParam(value) = self;
        value.get()
    }

    fn set(&self, value: f32) {
        let ParameterAccessor::PluginParam(cell) = self;
        cell.set(value);
    }
}

/// Metadata plus live value for one automatable parameter.
pub(crate) struct Parameter {
    pub id: ParameterId,
    /// "Element — Plugin — Name" (the Mixer strip's Volume/Pan skip the
    /// middle part), for anywhere one line names the parameter.
    pub display_name: String,
    /// The three levels the Automation targets dialog's tree groups by:
    /// the track (or "Master"), the plugin on it ("Mixer" for the
    /// track's own Volume/Pan), the parameter itself.
    pub element: String,
    pub plugin: String,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    /// How the Mixer's Volume/Pan knobs read a value.
    pub format: ui::KnobFormat,
    /// The knob's travel (`effects::ControlRange::taper`).
    pub taper: Taper,
    accessor: ParameterAccessor,
}

impl Parameter {
    pub fn get(&self) -> f32 {
        self.accessor.get()
    }

    /// Clamped into `min..=max`.
    pub fn set(&self, value: f32) {
        self.accessor.set(value.clamp(self.min, self.max));
    }

    /// The current value as the 0..100 % knob position an automation
    /// curve speaks in.
    pub fn position_percent(&self) -> f32 {
        self.taper.position_of(self.get(), self.min, self.max) * 100.0
    }
}

/// The `ParameterOwner::TrackStrip` indices of a track's own knobs.
pub(crate) mod strip {
    pub(crate) const VOLUME: usize = 0;
    pub(crate) const PAN: usize = 1;
    pub(crate) const INPUT_GAIN: usize = 2;
    pub(crate) const INPUT_PAN: usize = 3;
}

/// A track's own knob; the project file saves it by name, `index` is its `ParameterId` index.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StripControl {
    Volume = strip::VOLUME as isize,
    Pan = strip::PAN as isize,
    InputGain = strip::INPUT_GAIN as isize,
    InputPan = strip::INPUT_PAN as isize,
}

impl StripControl {
    pub(crate) fn index(self) -> usize {
        self as usize
    }

    pub(crate) fn from_index(index: usize) -> Option<StripControl> {
        use StripControl::*;
        [Volume, Pan, InputGain, InputPan]
            .into_iter()
            .find(|c| c.index() == index)
    }
}

impl crate::project::AutomationTargetData {
    /// A track was replaced by another (`replace_with_sample_track`): its Volume and Pan (a
    /// Sample track has no input knobs) and the
    /// effect slots in `kept`, which moved along, are now the new track's.
    pub(crate) fn follow_track(&mut self, old: u64, new: u64, kept: &[u64]) {
        use crate::project::AutomationTargetData as T;
        match self {
            T::TrackStrip {
                track_id,
                control:
                    crate::parameters::StripControl::Volume | crate::parameters::StripControl::Pan,
            } if *track_id == old => *track_id = new,
            T::TrackEffect {
                track_id, slot_id, ..
            } if *track_id == old && kept.contains(slot_id) => *track_id = new,
            _ => {}
        }
    }

    /// An effect moved to another chain got a new slot: a target aimed at the effect `from`
    /// now aims at `to` (a track's or Master's slot); its plugin and parameter stay.
    pub(crate) fn re_own(&mut self, from: ParameterOwner, to: ParameterOwner) {
        use crate::project::AutomationTargetData as T;
        if self.owner() != from {
            return;
        }
        let (T::TrackEffect {
            plugin, parameter, ..
        }
        | T::MasterEffect {
            plugin, parameter, ..
        }) = &*self
        else {
            return;
        };
        let (plugin, parameter) = (plugin.clone(), *parameter);
        *self = match to {
            ParameterOwner::TrackEffect(track_id, slot_id) => T::TrackEffect {
                track_id,
                slot_id,
                plugin,
                parameter,
            },
            ParameterOwner::MasterEffect(slot_id) => T::MasterEffect {
                slot_id,
                plugin,
                parameter,
            },
            _ => return,
        };
    }

    /// The owner it names.
    pub(crate) fn owner(&self) -> ParameterOwner {
        use crate::project::AutomationTargetData as T;
        match *self {
            T::TrackStrip { track_id, .. } => ParameterOwner::TrackStrip(track_id),
            T::Instrument { track_id, .. } => ParameterOwner::Instrument(track_id),
            T::TrackEffect {
                track_id, slot_id, ..
            } => ParameterOwner::TrackEffect(track_id, slot_id),
            T::MasterEffect { slot_id, .. } => ParameterOwner::MasterEffect(slot_id),
        }
    }
}

/// One of a track's own knobs (`strip`) as a `Parameter`.
fn strip_param(track: &Track, index: usize, ctl: &effects::EffectControl) -> Parameter {
    Parameter {
        id: ParameterId::PluginParam(ParameterOwner::TrackStrip(track.id), index),
        display_name: format!("{} — {}", track.name, ctl.name()),
        element: track.name.clone(),
        plugin: MIXER_STRIP_LABEL.to_string(),
        name: ctl.name().to_string(),
        min: ctl.min(),
        max: ctl.max(),
        default: ctl.default(),
        format: if matches!(index, strip::PAN | strip::INPUT_PAN) {
            ui::HOST_PAN_FORMAT
        } else {
            ui::HOST_PERCENT_FORMAT
        },
        taper: ctl.range.taper(),
        accessor: ParameterAccessor::PluginParam(ctl.value.clone()),
    }
}

/// A track's built-in Volume knob as a `Parameter`.
pub(crate) fn track_volume(track: &Track) -> Parameter {
    strip_param(track, strip::VOLUME, &track.track.volume_control)
}

/// Same idea as `track_volume`, for the Pan knob.
pub(crate) fn track_pan(track: &Track) -> Parameter {
    strip_param(track, strip::PAN, &track.track.pan_control)
}

/// The Tracks pane's Input gain knob.
pub(crate) fn track_input_gain(track: &Track) -> Parameter {
    strip_param(track, strip::INPUT_GAIN, &track.track.input_gain_control)
}

/// The Tracks pane's Input pan knob.
pub(crate) fn track_input_pan(track: &Track) -> Parameter {
    strip_param(track, strip::INPUT_PAN, &track.track.input_pan_control)
}

/// Whether `track` offers its strip knob `index` as an automation or link target. A Reference
/// skips its output stage, so its fader and output pan would be dead lanes; its input Gain and
/// Pan stay.
fn strip_knob_offered(track: &Track, index: usize) -> bool {
    !(track.kind.is_outside_mix() && matches!(index, strip::VOLUME | strip::PAN))
}

/// How the dialog's tree labels a track's own Volume/Pan "plugin".
pub(crate) const MIXER_STRIP_LABEL: &str = "Mixer";

/// Pushes every control of one owner onto `params`; `element` is the
/// track's name (or "Master"), `plugin` the instrument's or effect's.
fn push_plugin_params(
    params: &mut Vec<Parameter>,
    owner: ParameterOwner,
    element: &str,
    plugin: &str,
    controls: &[effects::EffectControl],
) {
    for (index, ctl) in controls.iter().enumerate() {
        // Keeps `index` (the parameter's identity) while leaving out what
        // automation can't or shouldn't drive.
        let flags = ctl.flags();
        if flags.hidden() || flags.read_only() || !flags.automatable() {
            continue;
        }
        params.push(Parameter {
            id: ParameterId::PluginParam(owner, index),
            display_name: format!("{element} — {plugin} — {}", ctl.name()),
            element: element.to_string(),
            plugin: plugin.to_string(),
            name: ctl.name().to_string(),
            min: ctl.min(),
            max: ctl.max(),
            default: ctl.default(),
            format: ui::percent_of_control(ctl),
            taper: ctl.range.taper(),
            accessor: ParameterAccessor::PluginParam(ctl.value.clone()),
        });
    }
}

/// Every automatable parameter in the session. `master_effects` is
/// `None` without a live audio engine.
pub(crate) fn list_parameters(
    tracks: &[Track],
    master_effects: Option<&effects::EffectChain>,
) -> Vec<Parameter> {
    let mut params = Vec::new();
    for track in tracks {
        if strip_knob_offered(track, strip::VOLUME) {
            params.push(track_volume(track));
        }
        if strip_knob_offered(track, strip::PAN) {
            params.push(track_pan(track));
        }
        if track.has_input_knobs() {
            params.push(track_input_gain(track));
            params.push(track_input_pan(track));
        }
        let instrument: Option<(&str, &[effects::EffectControl])> = match &track.slot {
            InstrumentSlot::Plugin(handle) => Some((&handle.display_name, &handle.controls)),
            InstrumentSlot::Empty | InstrumentSlot::Missing { .. } => None,
        };
        if let Some((plugin, controls)) = instrument {
            push_plugin_params(
                &mut params,
                ParameterOwner::Instrument(track.id),
                &track.name,
                plugin,
                controls,
            );
        }
        {
            let slots = track.track.effect_slots();
            for slot in slots.iter() {
                push_plugin_params(
                    &mut params,
                    ParameterOwner::TrackEffect(track.id, slot.id),
                    &track.name,
                    &slot.display_name,
                    &slot.controls,
                );
            }
        }
    }
    if let Some(master_effects) = master_effects {
        {
            let slots = master_effects.snapshot();
            for slot in slots.iter() {
                push_plugin_params(
                    &mut params,
                    ParameterOwner::MasterEffect(slot.id),
                    "Master",
                    &slot.display_name,
                    &slot.controls,
                );
            }
        }
    }
    params
}

/// The last parameter the user touched; `id` is `None` if resolution
/// failed.
#[derive(Clone)]
pub(crate) struct LastTouchedParameter {
    pub id: Option<ParameterId>,
    pub display_name: String,
    /// `ui_time` of the touch; only tests read it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub at: f64,
}

/// How many distinct touched parameters `RecentTouches` remembers.
pub(crate) const RECENT_TOUCHES_CAP: usize = 16;

/// The parameters the user touched lately, newest first, one entry per
/// parameter (a re-touch moves it to the front). Only touches that
/// resolved to a parameter are kept. Runtime only, never saved.
#[derive(Default)]
pub(crate) struct RecentTouches(std::collections::VecDeque<LastTouchedParameter>);

impl RecentTouches {
    pub fn push(&mut self, touch: LastTouchedParameter) {
        let Some(id) = touch.id else { return };
        self.0.retain(|t| t.id != Some(id));
        self.0.push_front(touch);
        self.0.truncate(RECENT_TOUCHES_CAP);
    }

    /// Newest first.
    pub fn iter(&self) -> impl Iterator<Item = &LastTouchedParameter> {
        self.0.iter()
    }

    pub fn retain(&mut self, keep: impl FnMut(&LastTouchedParameter) -> bool) {
        self.0.retain(keep);
    }
}

// Last-touched-parameter tracking. A thread-local mailbox drained once
// per frame by `SlimphonicApp::update`. Track volume/pan already know
// their `ParameterId` at the knob; a plugin's `EffectControl` is edited
// deep inside one of ~15 panel files that never know which track/slot
// it's mounted in, so they record only the control and
// `resolve_control_touch` identifies it by `Arc` identity next frame.

/// See the section comment above.
pub(crate) enum PendingTouch {
    /// A plugin control changed; resolved next frame by `Arc` identity.
    Control(Weak<atomic_value::AtomicF32>, String),
    /// A track volume/pan changed; already fully known.
    Resolved(ParameterId, String),
}

thread_local! {
    static PENDING_TOUCH: std::cell::RefCell<Option<PendingTouch>> = const { std::cell::RefCell::new(None) };
}

/// A user edit of `control` (a widget drag, scroll, click or typed value;
/// a VST3 editor's `performEdit`): latches the automation override, so the
/// user's value outlasts the gesture, then writes `value`, then records
/// the touch. Latched first: an automation pass landing between a write
/// and a later latch would overwrite a one-shot edit.
pub(crate) fn apply_user_edit(control: &effects::EffectControl, value: f32) {
    apply_edit(control, value, true);
}

/// `apply_user_edit`, with the touch optional: a hardware controller moves
/// a linked knob without becoming "the last touched parameter", so turning
/// it never steals the pending Link pair. A touch also marks a user gesture: only
/// that is reported to the draw's undo scope (a linked move has its own entry,
/// `app_midi_links.rs`).
pub(crate) fn apply_edit(control: &effects::EffectControl, value: f32, touch: bool) {
    if touch {
        write_recorded(control, value);
        record_control_touch(control);
    } else {
        control.latch_automation_override();
        control.value.set(value);
    }
}

/// A value the user set without touching a control (a preset load): latched and written like
/// a knob's edit, and reported to the draw's undo scope (`param_undo::note_edit`).
pub(crate) fn write_recorded(control: &effects::EffectControl, value: f32) {
    let before = control.value.get();
    control.latch_automation_override();
    control.value.set(value);
    if before != value {
        crate::param_undo::note_edit(control, before);
    }
}

/// The control `id` names, if its track or slot still exists.
pub(crate) fn control_of(
    tracks: &[Track],
    master_effects: Option<&effects::EffectChain>,
    id: ParameterId,
) -> Option<effects::EffectControl> {
    let ParameterId::PluginParam(owner, index) = id;
    let in_slot = |slots: &[Arc<effects::EffectSlot>], slot_id: u64| {
        slots
            .iter()
            .find(|s| s.id == slot_id)
            .and_then(|s| s.controls.get(index).cloned())
    };
    match owner {
        ParameterOwner::TrackStrip(track_id) => {
            let track = tracks.iter().find(|t| t.id == track_id)?;
            if !strip_knob_offered(track, index) {
                return None;
            }
            match index {
                strip::VOLUME => Some(track.track.volume_control.clone()),
                strip::PAN => Some(track.track.pan_control.clone()),
                strip::INPUT_GAIN => Some(track.track.input_gain_control.clone()),
                strip::INPUT_PAN => Some(track.track.input_pan_control.clone()),
                _ => None,
            }
        }
        ParameterOwner::Instrument(track_id) => {
            let track = tracks.iter().find(|t| t.id == track_id)?;
            match &track.slot {
                InstrumentSlot::Plugin(handle) => handle.controls.get(index).cloned(),
                InstrumentSlot::Empty | InstrumentSlot::Missing { .. } => None,
            }
        }
        ParameterOwner::TrackEffect(track_id, slot_id) => {
            let track = tracks.iter().find(|t| t.id == track_id)?;
            let slot = track.track.find_effect_slot(slot_id)?;
            slot.controls.get(index).cloned()
        }
        ParameterOwner::MasterEffect(slot_id) => in_slot(&master_effects?.snapshot(), slot_id),
    }
}

/// Every control in the session, for a pass that has to reach them all.
pub(crate) fn for_each_control(
    tracks: &[Track],
    master_effects: Option<&effects::EffectChain>,
    mut f: impl FnMut(&effects::EffectControl),
) {
    for track in tracks {
        for ctl in [
            &track.track.volume_control,
            &track.track.pan_control,
            &track.track.input_gain_control,
            &track.track.input_pan_control,
        ] {
            f(ctl);
        }
        if let InstrumentSlot::Plugin(handle) = &track.slot {
            handle.controls.iter().for_each(&mut f);
        }
        for slot in track.track.effect_slots().iter() {
            slot.controls.iter().for_each(&mut f);
        }
    }
    if let Some(master_effects) = master_effects {
        for slot in master_effects.snapshot().iter() {
            slot.controls.iter().for_each(&mut f);
        }
    }
}

/// Records `control` as the last-touched parameter. Last write wins.
/// Doesn't latch the override; a value write goes through
/// `apply_user_edit`.
pub(crate) fn record_control_touch(control: &effects::EffectControl) {
    // No lane or link can take such a parameter, so neither is offered it.
    if !control.flags().automatable() {
        return;
    }
    PENDING_TOUCH.with(|cell| {
        *cell.borrow_mut() = Some(PendingTouch::Control(
            Arc::downgrade(&control.value),
            control.name().to_string(),
        ))
    });
}

/// Called by the mixer's volume/pan knobs on change.
pub(crate) fn record_resolved_touch(id: ParameterId, display_name: String) {
    PENDING_TOUCH.with(|cell| *cell.borrow_mut() = Some(PendingTouch::Resolved(id, display_name)));
}

/// The once-per-frame drain.
pub(crate) fn take_pending_touch() -> Option<PendingTouch> {
    PENDING_TOUCH.with(|cell| cell.borrow_mut().take())
}

/// Resolves a control touch to a `ParameterId` by walking every hosted
/// control; `None` (with `fallback_name`) if the control is gone.
pub(crate) fn resolve_control_touch(
    tracks: &[Track],
    master_effects: Option<&effects::EffectChain>,
    weak: &Weak<atomic_value::AtomicF32>,
    fallback_name: &str,
) -> (Option<ParameterId>, String) {
    let Some(cell) = weak.upgrade() else {
        return (None, fallback_name.to_string());
    };
    for track in tracks {
        let instrument_controls: Option<&[effects::EffectControl]> = match &track.slot {
            InstrumentSlot::Plugin(handle) => Some(&handle.controls),
            InstrumentSlot::Empty | InstrumentSlot::Missing { .. } => None,
        };
        if let Some(controls) = instrument_controls {
            if let Some((index, ctl)) = controls
                .iter()
                .enumerate()
                .find(|(_, c)| Arc::ptr_eq(&c.value, &cell))
            {
                return (
                    Some(ParameterId::PluginParam(
                        ParameterOwner::Instrument(track.id),
                        index,
                    )),
                    format!("{} — {}", track.name, ctl.name()),
                );
            }
        }
        {
            let slots = track.track.effect_slots();
            for slot in slots.iter() {
                if let Some((index, ctl)) = slot
                    .controls
                    .iter()
                    .enumerate()
                    .find(|(_, c)| Arc::ptr_eq(&c.value, &cell))
                {
                    return (
                        Some(ParameterId::PluginParam(
                            ParameterOwner::TrackEffect(track.id, slot.id),
                            index,
                        )),
                        format!("{} — {} — {}", track.name, slot.display_name, ctl.name()),
                    );
                }
            }
        }
    }
    if let Some(master_effects) = master_effects {
        let slots = master_effects.snapshot();
        for slot in slots.iter() {
            if let Some((index, ctl)) = slot
                .controls
                .iter()
                .enumerate()
                .find(|(_, c)| Arc::ptr_eq(&c.value, &cell))
            {
                return (
                    Some(ParameterId::PluginParam(
                        ParameterOwner::MasterEffect(slot.id),
                        index,
                    )),
                    format!("Master — {} — {}", slot.display_name, ctl.name()),
                );
            }
        }
    }
    (None, fallback_name.to_string())
}

#[cfg(test)]
mod reference_tests;

#[cfg(test)]
mod target_filter_tests {
    use super::*;
    use crate::clap_host::{instantiate, plugins_in_file};

    #[test]
    fn hidden_read_only_and_non_automatable_params_are_not_targets() {
        let path = crate::plugin_library::bundled_clap("slimphonic_test_probe", "test_probe.clap");
        let info = plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .unwrap();
        let (_effect, controls) = instantiate(&info, 48_000, 512).expect("loads");
        // A control with none of the flags at all.
        controls[5].set_meta(effects::ControlMeta {
            flags: effects::ControlFlags::from_clap(0),
            ..controls[5].meta()
        });
        let mut params = Vec::new();
        push_plugin_params(
            &mut params,
            ParameterOwner::Instrument(1),
            "t",
            "p",
            &controls,
        );
        let indices: Vec<usize> = params
            .iter()
            .map(|p| {
                let ParameterId::PluginParam(_, index) = p.id;
                index
            })
            .collect();
        assert_eq!(
            indices,
            [0, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
            "Hidden (1), Read Only (2) and the flagless Steps (5) are out; the rest keep their index"
        );
    }
}

#[cfg(test)]
mod recent_touches_tests {
    use super::*;

    fn touch(n: usize) -> LastTouchedParameter {
        LastTouchedParameter {
            id: Some(ParameterId::PluginParam(ParameterOwner::MasterEffect(1), n)),
            display_name: format!("p{n}"),
            at: n as f64,
        }
    }

    fn names(r: &RecentTouches) -> Vec<String> {
        r.iter().map(|t| t.display_name.clone()).collect()
    }

    #[test]
    fn a_retouch_moves_the_entry_to_the_front_without_duplicating_it() {
        let mut r = RecentTouches::default();
        r.push(touch(1));
        r.push(touch(2));
        r.push(touch(3));
        r.push(touch(1));
        assert_eq!(names(&r), ["p1", "p3", "p2"]);
    }

    #[test]
    fn the_history_keeps_only_the_newest_sixteen() {
        let mut r = RecentTouches::default();
        for n in 0..RECENT_TOUCHES_CAP + 5 {
            r.push(touch(n));
        }
        assert_eq!(r.iter().count(), RECENT_TOUCHES_CAP);
        assert_eq!(
            r.iter().next().unwrap().display_name,
            format!("p{}", RECENT_TOUCHES_CAP + 4)
        );
    }

    #[test]
    fn a_touch_that_resolved_to_nothing_is_not_listed() {
        let mut r = RecentTouches::default();
        r.push(LastTouchedParameter {
            id: None,
            display_name: "?".into(),
            at: 0.0,
        });
        assert_eq!(r.iter().count(), 0);
    }

    #[test]
    fn retain_prunes_entries() {
        let mut r = RecentTouches::default();
        r.push(touch(1));
        r.push(touch(2));
        r.retain(|t| t.display_name != "p1");
        assert_eq!(names(&r), ["p2"]);
    }
}
