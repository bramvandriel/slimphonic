//! Controller links on the session: a hardware CC bound to a parameter.
//! The MIDI thread diverts a linked CC (`midi.rs`) into a mailbox; once a
//! frame this drains it and moves the knobs, in taper percent like an
//! automation curve, so a frequency knob sweeps equal octaves per step.
//! The pure parts are `midi_links.rs`.

use crate::app_state::new_id;
use crate::automation::{self, SpanEdit, SpanInstance};
use crate::clip_placement::{Placement, PlacementLength};
use crate::effects::EffectControl;
use crate::midi_links::{
    clamp_delta, percent_for_absolute, step_percent, ControllerLink, LastMovedCc, LinkMode,
};
use crate::parameters::{self, LastTouchedParameter, ParameterId, ParameterOwner};
use crate::{AutomationClipInstance, SlimphonicApp, TrackKind};

/// One linked knob's moves during the running take (Latch, plan 5.4): kept
/// from its first move until Stop, when they become an automation clip.
pub(crate) struct AutomationTake {
    /// The knob's position before the first move; it goes back there at
    /// Stop, so a Play from the top sounds as before the take.
    pub pre_take_percent: f32,
    /// `(song beat, taper percent)` in the order they arrived; a later
    /// loop pass follows the earlier one.
    pub samples: Vec<(f64, f32)>,
    /// Shares its cells with the live control.
    pub control: EffectControl,
    /// The furthest song beat seen, a move or the playhead: where the
    /// clip ends.
    pub last_beat: f64,
}

/// A run of linked CC moves that shares one undo step: it goes on while the
/// next CC comes within `BURST_GAP_NS` and no other step was made since.
#[derive(Default)]
pub(crate) struct LinkBurst {
    last_ns: u64,
    /// `edit_history::edit_revision()` after the burst's own pushes.
    revision: u64,
    /// The app step (strip knobs) is made.
    app_step: bool,
    /// Per plugin, its `param_undo`'s `pushed()` after this burst's entry.
    entries: std::collections::HashMap<ParameterOwner, u64>,
}

const BURST_GAP_NS: u64 = 500_000_000;

/// Runs `f` on the `param_undo` of the plugin `owner` names with its
/// controls; `None` for a strip owner or a plugin that is gone.
fn with_param_undo<R>(
    tracks: &mut [crate::Track],
    master: Option<&crate::effects::EffectChain>,
    owner: ParameterOwner,
    f: impl FnOnce(&mut crate::param_undo::ParamUndo, &[EffectControl]) -> Option<R>,
) -> Option<R> {
    fn in_slot<R>(
        slots: &[std::sync::Arc<crate::effects::EffectSlot>],
        id: u64,
        f: impl FnOnce(&mut crate::param_undo::ParamUndo, &[EffectControl]) -> Option<R>,
    ) -> Option<R> {
        let slot = slots.iter().find(|s| s.id == id)?;
        let mut undo = crate::lock::LockIgnorePoison::lock_ignore_poison(&slot.param_undo);
        f(&mut undo, &slot.controls)
    }
    match owner {
        ParameterOwner::TrackStrip(_) => None,
        ParameterOwner::Instrument(id) => {
            let track = tracks.iter_mut().find(|t| t.id == id)?;
            match &track.slot {
                crate::InstrumentSlot::Plugin(handle) => {
                    track.view.param_undo.bind(&handle.controls);
                    f(&mut track.view.param_undo, &handle.controls)
                }
                _ => None,
            }
        }
        ParameterOwner::TrackEffect(id, slot) => {
            let track = tracks.iter().find(|t| t.id == id)?;
            in_slot(&track.track.effect_slots(), slot, f)
        }
        ParameterOwner::MasterEffect(slot) => in_slot(&master?.snapshot(), slot, f),
    }
}

fn percent_of(control: &EffectControl) -> f32 {
    100.0
        * control
            .range
            .taper()
            .position_of(control.value.get(), control.min(), control.max())
}

impl SlimphonicApp {
    /// Keeps the running automation takes' end on the playhead.
    pub(crate) fn follow_playhead_for_automation(&mut self) {
        if !self.playing || self.takes.automation_takes.is_empty() {
            return;
        }
        let Some(audio) = &self.audio else { return };
        let now = f64::from(audio.playhead_beats());
        for take in self.takes.automation_takes.values_mut() {
            take.last_beat = take.last_beat.max(now);
        }
    }

    /// The song beat a message that arrived at `now_ns` was heard at, from
    /// the callback's stamps; `None` while stopped.
    fn beat_at_arrival(&self, now_ns: u64) -> Option<f64> {
        let audio = self.audio.as_ref()?;
        audio
            .transport_stamps()
            .beat_at_ns(now_ns, &self.played_map())
    }

    /// The pending pair: the parameter the user touched last and the CC
    /// that moved last. Both stay for the session; the parameter goes when
    /// its target does.
    pub(crate) fn pending_link_pair(&self) -> Option<(LastTouchedParameter, LastMovedCc)> {
        let touched = self.last_touched_parameter.as_ref()?;
        touched.id?;
        let moved = self.midi.last_moved_cc()?;
        Some((touched.clone(), moved))
    }

    /// Adds `link` as one undo step.
    pub(crate) fn add_link(&mut self, link: ControllerLink) {
        self.as_one_undo_step(|app| app.links.push(link));
        self.links_dirty = true;
    }

    pub(crate) fn remove_link(&mut self, index: usize) {
        if index >= self.links.len() {
            return;
        }
        self.as_one_undo_step(|app| {
            app.links.remove(index);
        });
        self.links_dirty = true;
    }

    /// The user picked `mode`: it stays until "Detect again".
    pub(crate) fn set_link_mode(&mut self, index: usize, mode: LinkMode) {
        if self
            .links
            .get(index)
            .is_none_or(|l| l.mode == mode && l.mode_overridden)
        {
            return;
        }
        self.as_one_undo_step(|app| {
            let link = &mut app.links[index];
            link.mode = mode;
            link.mode_overridden = true;
            link.redetect_after_ns = None;
        });
    }

    /// "Detect again": the link follows the detection of its knob's next wiggle.
    pub(crate) fn redetect_link_mode(&mut self, index: usize) {
        if index >= self.links.len() {
            return;
        }
        self.push_app_undo();
        if let Some(link) = self.links.get_mut(index) {
            link.mode_overridden = false;
            link.redetect_after_ns = Some(crate::live_events::now_ns());
        }
    }

    /// Applies a wiggle's detected mode to the links waiting for it; a link
    /// stops waiting once its knob rests for a second.
    fn follow_redetection(&mut self) {
        if self.links.iter().all(|l| l.redetect_after_ns.is_none()) {
            return;
        }
        let Some(moved) = self.midi.last_moved_cc() else {
            return;
        };
        let now = crate::live_events::now_ns();
        let devices = self.midi.devices();
        for link in &mut self.links {
            let Some(after) = link.redetect_after_ns else {
                continue;
            };
            let same_knob = devices.present_index_of(&link.device) == Some(moved.device)
                && (link.channel, link.cc) == (moved.channel, moved.cc);
            if !same_knob || moved.since_ns <= after {
                continue;
            }
            link.mode = moved.mode;
            if now.saturating_sub(moved.since_ns) > 1_000_000_000 {
                link.redetect_after_ns = None;
            }
        }
    }

    /// Turns off every link whose target `matches` (a plugin that is gone,
    /// a deleted track): re-aiming it at the new plugin's same-numbered
    /// parameter would be wrong. Tells the status line.
    pub(crate) fn deactivate_links_matching(
        &mut self,
        matches: &dyn Fn(ParameterOwner, usize) -> bool,
    ) {
        let mut lost = 0;
        for link in &mut self.links {
            let ParameterId::PluginParam(owner, index) = link.target;
            if link.active && matches(owner, index) {
                link.active = false;
                lost += 1;
            }
        }
        if lost > 0 {
            self.links_dirty = true;
            self.status.warn(if lost == 1 {
                "A controller link on the removed plugin went inactive.".to_string()
            } else {
                format!("{lost} controller links on the removed plugin went inactive.")
            });
        }
    }

    /// Marks, on every control, whether a link drives it (the knob dot).
    pub(crate) fn refresh_linked_flags(&mut self) {
        let master = self.audio.as_ref().map(|a| &*a.master_effects);
        parameters::for_each_control(&self.tracks, master, |ctl| ctl.set_linked(false));
        for link in self.links.iter().filter(|l| l.active) {
            if let Some(ctl) = parameters::control_of(&self.tracks, master, link.target) {
                ctl.set_linked(true);
            }
        }
        self.links_dirty = false;
    }

    /// Retries every lost target and lost link: one that resolves now, because its plugin
    /// came back (undo, a rescan, a missing plugin located), goes live again. A lost one
    /// whose plugin is another stays lost; nothing is ever re-pointed.
    pub(crate) fn resolve_lost_targets(&mut self) {
        for idx in 0..self.tracks.len() {
            let revived: Vec<(usize, ParameterId)> = self.tracks[idx]
                .lost_targets
                .iter()
                .enumerate()
                .filter_map(
                    |(k, lost)| match self.resolve_target(lost.saved.as_ref()?, Some) {
                        parameters::TargetFate::Live(id) => Some((k, id)),
                        _ => None,
                    },
                )
                .collect();
            for (k, id) in revived.into_iter().rev() {
                let track = &mut self.tracks[idx];
                track.lost_targets.remove(k);
                if !track.automation_targets.contains(&id) {
                    track.automation_targets.push(id);
                }
            }
        }
        let revived: Vec<(usize, ParameterId)> = self
            .lost_links
            .iter()
            .enumerate()
            .filter_map(
                |(k, data)| match self.resolve_target(data.target.as_ref()?, Some) {
                    parameters::TargetFate::Live(id) => Some((k, id)),
                    _ => None,
                },
            )
            .collect();
        for (k, id) in revived.into_iter().rev() {
            let data = self.lost_links.remove(k);
            if let Some(mode) = LinkMode::from_id(&data.mode) {
                self.links.push(ControllerLink::from_saved(&data, mode, id));
                self.links_dirty = true;
            }
        }
    }

    /// Once a frame: moves the knobs the diverted CC messages drive.
    pub(crate) fn update_links(&mut self) {
        self.resolve_lost_targets();
        if self.links_dirty {
            self.refresh_linked_flags();
        }
        self.follow_redetection();
        while let Some(event) = self.midi.pop_linked_cc() {
            self.apply_linked_cc(event);
        }
        self.apply_mpe_configurations();
        let dropped = self.midi.linked_cc_dropped();
        if dropped > self.linked_cc_dropped_reported {
            self.linked_cc_dropped_reported = dropped;
            self.status.warn(format!(
                "{dropped} controller messages were dropped (the app fell behind)."
            ));
        }
    }

    /// A device that sent an MPE configuration message gets its MPE switch on.
    /// The GUI is the switch's only writer.
    fn apply_mpe_configurations(&mut self) {
        for index in self.midi.take_mpe_configured() {
            let Some(entry) = self.midi.devices().entry(index) else {
                continue;
            };
            if entry.mpe {
                continue;
            }
            let label = entry.id.short_label().to_string();
            match self.midi.set_mpe(index, true) {
                Ok(()) => self
                    .status
                    .info(format!("{label} sent an MPE configuration: MPE on")),
                Err(e) => self.status.warn(format!(
                    "{label} sent an MPE configuration: MPE on, but {e}"
                )),
            }
        }
    }

    fn apply_linked_cc(&mut self, event: crate::midi_links::LinkedCcEvent) {
        let master = self.audio.as_ref().map(|a| &*a.master_effects);
        let devices = self.midi.devices();
        let mut moved: Vec<(ParameterId, EffectControl, f32, f32)> = Vec::new();
        for link in &self.links {
            if !link.active
                || (link.channel, link.cc) != (event.channel, event.cc)
                || devices.present_index_of(&link.device) != Some(event.device)
            {
                continue;
            }
            let Some(ctl) = parameters::control_of(&self.tracks, master, link.target) else {
                continue;
            };
            let percent = match link.mode {
                LinkMode::Absolute => percent_for_absolute(event.value),
                LinkMode::Relative(encoding) => {
                    let current = 100.0
                        * ctl
                            .range
                            .taper()
                            .position_of(ctl.value.get(), ctl.min(), ctl.max());
                    let steps = clamp_delta(encoding.decode(event.value));
                    (current + step_percent(steps)).clamp(0.0, 100.0)
                }
            };
            let before = percent_of(&ctl);
            moved.push((link.target, ctl, before, percent));
        }
        let taking = self.recording && self.playing;
        if taking {
            self.link_burst = None;
        } else if !moved.is_empty() {
            let targets: Vec<(ParameterId, f32)> = moved
                .iter()
                .map(|(target, ctl, _, _)| (*target, ctl.value.get()))
                .collect();
            self.note_linked_burst(event.now_ns, &targets);
        }
        for (_, ctl, _, percent) in &moved {
            parameters::apply_edit(ctl, ctl.range.value_at_percent(*percent), false);
        }
        if self.recording && self.playing {
            if let Some(beat) = self.beat_at_arrival(event.now_ns) {
                for (target, control, before, percent) in moved {
                    self.record_knob_move(target, control, before, beat, percent);
                }
            }
        }
    }

    /// The undo step of a linked CC burst, made before the write: one app
    /// step for the strip knobs and one entry in each plugin's own
    /// `param_undo` (an app undo leaves a kept plugin's parameters alone).
    /// `targets` holds each moved parameter with its value before the move.
    fn note_linked_burst(&mut self, now_ns: u64, targets: &[(ParameterId, f32)]) {
        let mut burst = match self.link_burst.take() {
            Some(b)
                if now_ns.saturating_sub(b.last_ns) <= BURST_GAP_NS
                    && b.revision == crate::edit_history::edit_revision() =>
            {
                b
            }
            _ => LinkBurst::default(),
        };
        burst.last_ns = now_ns;
        for &(target, was) in targets {
            let ParameterId::PluginParam(owner, index) = target;
            if matches!(owner, ParameterOwner::TrackStrip(_)) {
                if !burst.app_step {
                    self.push_app_undo();
                    burst.app_step = true;
                }
                continue;
            }
            let master = self.audio.as_ref().map(|a| &*a.master_effects);
            let known = burst.entries.get(&owner).copied();
            let made = with_param_undo(&mut self.tracks, master, owner, |undo, controls| {
                if known.is_some_and(|pushed| undo.extend_burst(pushed, index, was)) {
                    return known;
                }
                undo.begin_burst(controls, index, was);
                Some(undo.pushed())
            });
            if let Some(pushed) = made {
                burst.entries.insert(owner, pushed);
            }
        }
        burst.revision = crate::edit_history::edit_revision();
        self.link_burst = Some(burst);
    }

    /// One recorded move. The first one of a parameter keeps its pre-take
    /// value and holds the parameter as the user's until Stop: a loop wrap
    /// would otherwise hand it back to its old automation (plan 3.3).
    fn record_knob_move(
        &mut self,
        target: ParameterId,
        control: EffectControl,
        before: f32,
        beat: f64,
        percent: f32,
    ) {
        let take = self
            .takes
            .automation_takes
            .entry(target)
            .or_insert_with(|| {
                control.set_user_controlled(true);
                AutomationTake {
                    pre_take_percent: before,
                    samples: Vec::new(),
                    control,
                    last_beat: beat,
                }
            });
        take.samples.push((beat, percent));
        take.last_beat = take.last_beat.max(beat);
    }

    /// The automation recorder's half of a Stop or punch-out: each moved
    /// knob becomes one library clip from its first move's bar to the bar
    /// after the stop, on a Linked Automation Track whose only target is
    /// that parameter, replacing what lay under the span on every such
    /// track; the knob goes back to its pre-take value and is released, so
    /// the recording drives it on the next Play. Runs inside the caller's
    /// undo step. Returns the clips made and warnings for the status line.
    pub(crate) fn finish_automation_takes(&mut self) -> (usize, Vec<String>) {
        let takes = std::mem::take(&mut self.takes.automation_takes);
        let mut made = 0;
        let mut warnings = Vec::new();
        for (target, take) in takes {
            take.control
                .value
                .set(take.control.range.value_at_percent(take.pre_take_percent));
            take.control.set_user_controlled(false);
            if take.samples.is_empty() {
                continue;
            }
            if self.place_recorded_automation(target, &take, &mut warnings) {
                made += 1;
            }
        }
        (made, warnings)
    }

    fn place_recorded_automation(
        &mut self,
        target: ParameterId,
        take: &AutomationTake,
        warnings: &mut Vec<String>,
    ) -> bool {
        let first = take.samples.iter().map(|s| s.0).fold(f64::MAX, f64::min);
        let last = take
            .samples
            .iter()
            .map(|s| s.0)
            .fold(take.last_beat, f64::max);
        let (start, end) = crate::midi_take::take_bounds(first, last, self.bar_beats());
        let points = automation::record_points(
            f64::from(start),
            f64::from(end - start),
            take.pre_take_percent,
            &take.samples,
        );
        let master = self.audio.as_ref().map(|a| &*a.master_effects);
        let display = parameters::list_parameters(&self.tracks, master)
            .into_iter()
            .find(|p| p.id == target)
            .map_or_else(|| "Parameter".to_string(), |p| p.display_name);

        // The track a child hangs under: the parameter's own track when it
        // can take one, else none (a free top-level track).
        let ParameterId::PluginParam(owner, _) = target;
        let parent = owner.track_id().filter(|&p| {
            self.kind_of(p)
                .is_some_and(|k| k.accepts_child(TrackKind::Automation))
        });
        let exact = |app: &Self| -> Vec<usize> {
            app.tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    t.kind == TrackKind::Automation && t.automation_targets == [target]
                })
                .map(|(i, _)| i)
                .collect()
        };
        for track in &self.tracks {
            if track.kind == TrackKind::Automation
                && track.automation_targets.len() > 1
                && track.automation_targets.contains(&target)
            {
                warnings.push(format!(
                    "{display}: automation on {} also drives other targets, left as is",
                    track.name
                ));
            }
        }
        let mut exact_tracks = exact(self);
        let home = exact_tracks
            .iter()
            .copied()
            .find(|&i| self.tracks[i].parent_id == parent);
        let home = match home {
            Some(i) => i,
            None => {
                let id = match parent {
                    Some(p) => self.add_automation_for(p, false),
                    None => None,
                }
                .unwrap_or_else(|| self.add_top_level_automation(false));
                let idx = self.tracks.iter().position(|t| t.id == id).unwrap_or(0);
                self.tracks[idx].add_automation_target(target);
                exact_tracks = exact(self);
                idx
            }
        };
        for &idx in &exact_tracks {
            self.clear_automation_span(idx, start, end);
        }
        let clip_id = self.push_library_automation_clip(points, end - start);
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            clip.name = display;
        }
        self.create_automation_instance(home, clip_id, start);
        true
    }

    /// Clears `[start, end)` of one Automation track's lane
    /// (`automation::replace_span`): placements are removed, shortened or
    /// split, never the library clips they share.
    pub(crate) fn clear_automation_span(&mut self, track_idx: usize, start: f32, end: f32) {
        let library = &self.automation_library;
        let spans: Vec<SpanInstance> = self.tracks[track_idx]
            .automation_instances
            .iter()
            .map(|inst| SpanInstance {
                id: inst.id,
                clip_id: inst.clip_id,
                start: inst.placement.start_beat,
                trim_start: inst.placement.trim_start,
                length: inst.effective_length(library),
            })
            .collect();
        for edit in automation::replace_span(&spans, start, end) {
            match edit {
                SpanEdit::Remove(id) => self.tracks[track_idx]
                    .automation_instances
                    .retain(|i| i.id != id),
                SpanEdit::Set {
                    id,
                    start,
                    trim_start,
                    length,
                } => {
                    if let Some(inst) = self.tracks[track_idx]
                        .automation_instances
                        .iter_mut()
                        .find(|i| i.id == id)
                    {
                        inst.placement = Placement {
                            start_beat: start,
                            trim_start,
                            length: PlacementLength::Pinned(length),
                        };
                    }
                }
                SpanEdit::Add {
                    clip_id,
                    start,
                    trim_start,
                    length,
                } => {
                    let id = new_id();
                    self.tracks[track_idx]
                        .automation_instances
                        .push(AutomationClipInstance {
                            id,
                            clip_id,
                            placement: Placement {
                                start_beat: start,
                                trim_start,
                                length: PlacementLength::Pinned(length),
                            },
                        });
                }
            }
        }
        // A generated clip's cycles start at its own start; a piece left of
        // the recording keeps no trim.
        self.pin_generated_instance_trims();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::DeviceId;
    use crate::midi_links::RelativeEncoding;
    use crate::parameters::{strip, ParameterOwner};
    use eframe::egui;

    const PAD_PORT: &str = "Pad:Pad MIDI 1 20:0";
    const PAD_ID: &str = "Pad:Pad MIDI 1";
    /// The pad's device index in `app`'s registry (see `send`).
    fn pad(app: &SlimphonicApp) -> u16 {
        app.midi
            .devices()
            .index_of(&DeviceId::new(PAD_ID))
            .expect("the pad is plugged")
    }
    const CC: u8 = 74;

    fn app_with_ports(ports: &[&str]) -> SlimphonicApp {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.midi.plug_for_test(ports);
        app
    }

    fn sync(app: &SlimphonicApp) {
        app.midi.set_routes(app.live_routes());
    }

    #[test]
    fn an_mpe_configuration_message_switches_the_device_on_and_says_so() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_ports(&[PAD_PORT]);
            let index = pad(&app);
            assert!(!app.midi.devices().entry(index).unwrap().mpe);
            for message in [[0xB0, 101, 0], [0xB0, 100, 6], [0xB0, 6, 15]] {
                app.midi.receive_from_for_test(index, &message);
            }
            app.update_links();
            assert!(app.midi.devices().entry(index).unwrap().mpe);
            assert!(app
                .status
                .text()
                .unwrap()
                .ends_with("sent an MPE configuration: MPE on"));
            assert!(crate::settings::load_midi_devices().iter().any(|d| d.mpe));
            sync(&app);
            assert_eq!(app.live_routes().mpe_devices, vec![index]);
        });
    }

    fn volume_of(app: &SlimphonicApp, idx: usize) -> ParameterId {
        ParameterId::PluginParam(
            ParameterOwner::TrackStrip(app.tracks[idx].id),
            strip::VOLUME,
        )
    }

    fn pan_of(app: &SlimphonicApp, idx: usize) -> ParameterId {
        ParameterId::PluginParam(ParameterOwner::TrackStrip(app.tracks[idx].id), strip::PAN)
    }

    fn link(target: ParameterId, cc: u8, mode: LinkMode) -> ControllerLink {
        ControllerLink {
            device: DeviceId::new(PAD_ID),
            channel: 0,
            cc,
            target,
            mode,
            mode_overridden: false,
            redetect_after_ns: None,
            active: true,
        }
    }

    fn percent(app: &SlimphonicApp, target: ParameterId) -> f32 {
        let ctl = parameters::control_of(&app.tracks, None, target).unwrap();
        100.0
            * ctl
                .range
                .taper()
                .position_of(ctl.value.get(), ctl.min(), ctl.max())
    }

    fn set_percent(app: &SlimphonicApp, target: ParameterId, percent: f32) {
        let ctl = parameters::control_of(&app.tracks, None, target).unwrap();
        ctl.value.set(ctl.range.value_at_percent(percent));
    }

    /// A CC from the pad. Its device index comes from the registry, not a
    /// constant: the registry starts from the user's own settings.json
    /// when this test runs alone, and the pad then lands past their devices.
    fn send(app: &SlimphonicApp, cc: u8, value: u8) {
        app.midi.receive_from_for_test(pad(app), &[0xB0, cc, value]);
    }

    /// One linked pad, one instrument track, routes synced.
    fn linked_app(mode: LinkMode) -> (SlimphonicApp, ParameterId) {
        let mut app = app_with_ports(&[PAD_PORT]);
        let idx = app.add_empty_instrument_track();
        let target = volume_of(&app, idx);
        app.add_link(link(target, CC, mode));
        sync(&app);
        (app, target)
    }

    const MS: u64 = 1_000_000;

    fn cc_at(app: &mut SlimphonicApp, cc: u8, value: u8, now_ns: u64) {
        let device = pad(app);
        app.apply_linked_cc(crate::midi_links::LinkedCcEvent {
            device,
            channel: 0,
            cc,
            value,
            now_ns,
        });
    }

    fn steps(app: &SlimphonicApp) -> usize {
        app.undo.undo_stack.len()
    }

    #[test]
    fn a_linked_cc_burst_is_one_undo_step_and_marks_unsaved() {
        let (mut app, target) = linked_app(LinkMode::Absolute);
        set_percent(&app, target, 25.0);
        let start = percent(&app, target);
        app.mark_saved();
        let depth = steps(&app);
        for i in 0..10u64 {
            cc_at(&mut app, CC, (20 + i * 10) as u8, i * 20 * MS);
        }
        assert_eq!(steps(&app), depth + 1);
        assert!(app.has_unsaved_work());
        assert!(percent(&app, target) > 60.0);
        app.undo();
        assert!((percent(&app, target) - start).abs() < 0.01);
        assert_eq!(steps(&app), depth);
    }

    #[test]
    fn a_pause_opens_a_new_step() {
        let (mut app, _) = linked_app(LinkMode::Absolute);
        let depth = steps(&app);
        cc_at(&mut app, CC, 10, 0);
        cc_at(&mut app, CC, 20, 400 * MS);
        assert_eq!(steps(&app), depth + 1);
        cc_at(&mut app, CC, 30, 901 * MS);
        assert_eq!(steps(&app), depth + 2);
    }

    #[test]
    fn a_second_knob_joins_the_open_burst() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let idx = app.add_empty_instrument_track();
        let (volume, pan) = (volume_of(&app, idx), pan_of(&app, idx));
        app.add_link(link(volume, CC, LinkMode::Absolute));
        app.add_link(link(pan, CC + 1, LinkMode::Absolute));
        sync(&app);
        let (v0, p0) = (percent(&app, volume), percent(&app, pan));
        let depth = steps(&app);
        cc_at(&mut app, CC, 100, 0);
        cc_at(&mut app, CC + 1, 100, 100 * MS);
        cc_at(&mut app, CC, 90, 200 * MS);
        assert_eq!(steps(&app), depth + 1);
        app.undo();
        assert!((percent(&app, volume) - v0).abs() < 0.01);
        assert!((percent(&app, pan) - p0).abs() < 0.01);
    }

    #[test]
    fn another_step_between_cc_moves_opens_a_new_burst() {
        let (mut app, _) = linked_app(LinkMode::Absolute);
        let depth = steps(&app);
        cc_at(&mut app, CC, 10, 0);
        app.push_app_undo();
        cc_at(&mut app, CC, 20, 100 * MS);
        assert_eq!(steps(&app), depth + 3);
    }

    #[test]
    fn recording_automation_makes_no_extra_step() {
        let (mut app, _) = linked_app(LinkMode::Absolute);
        app.recording = true;
        app.playing = true;
        let (depth, revision) = (steps(&app), crate::edit_history::edit_revision());
        cc_at(&mut app, CC, 10, 0);
        cc_at(&mut app, CC, 20, 100 * MS);
        assert_eq!(steps(&app), depth);
        assert_eq!(crate::edit_history::edit_revision(), revision);
    }

    #[test]
    fn undo_of_a_plugin_parameter_burst_restores_it() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let idx = app.add_track_with_clap_plugin(
            &crate::bundled_triadic_synth_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            "Slim Triadic Synth",
        );
        let id = app.tracks[idx].id;
        let target = ParameterId::PluginParam(ParameterOwner::Instrument(id), 0);
        app.add_link(link(target, CC, LinkMode::Absolute));
        sync(&app);
        let ctl = parameters::control_of(&app.tracks, None, target).unwrap();
        let start = ctl.value.get();
        let (depth, revision) = (steps(&app), crate::edit_history::edit_revision());
        for i in 0..5u64 {
            cc_at(&mut app, CC, (10 + i * 20) as u8, i * 20 * MS);
        }
        assert_ne!(ctl.value.get(), start);
        assert_eq!(steps(&app), depth, "an app undo never reaches a plugin");
        assert!(crate::edit_history::edit_revision() > revision, "unsaved");
        let controls = ctl_controls(&app, idx);
        assert!(app.tracks[idx].view.param_undo.undo(&controls, None));
        assert_eq!(ctl.value.get(), start);
        assert!(
            !app.tracks[idx].view.param_undo.undo(&controls, None),
            "one entry"
        );
    }

    fn ctl_controls(app: &SlimphonicApp, idx: usize) -> Vec<EffectControl> {
        match &app.tracks[idx].slot {
            crate::InstrumentSlot::Plugin(handle) => handle.controls.clone(),
            _ => panic!("no plugin"),
        }
    }

    #[test]
    fn one_cc_drives_several_parameters() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let (a, b) = (
            app.add_empty_instrument_track(),
            app.add_empty_instrument_track(),
        );
        let targets = [volume_of(&app, a), pan_of(&app, a), volume_of(&app, b)];
        for target in targets {
            app.add_link(link(target, CC, LinkMode::Absolute));
        }
        sync(&app);
        send(&app, CC, 127);
        app.update_links();
        for target in targets {
            assert!((percent(&app, target) - 100.0).abs() < 0.01);
        }
        send(&app, CC, 0);
        app.update_links();
        for target in targets {
            assert!(percent(&app, target).abs() < 0.01);
        }
    }

    #[test]
    fn linked_cc_never_reaches_the_instrument() {
        let (mut app, _) = linked_app(LinkMode::Absolute);
        app.selection = crate::Selection::single(app.tracks[0].id);
        sync(&app);
        let ring = |app: &SlimphonicApp| {
            std::iter::from_fn(|| app.tracks[0].track.pop_live_event()).count()
        };
        send(&app, CC, 64);
        assert_eq!(ring(&app), 0, "a linked CC is the link's, not the track's");
        send(&app, CC + 1, 64);
        assert_eq!(ring(&app), 1, "an unlinked CC still reaches the track");
    }

    #[test]
    fn absolute_link_jumps_in_taper_percent() {
        let (mut app, target) = linked_app(LinkMode::Absolute);
        set_percent(&app, target, 10.0);
        send(&app, CC, 64);
        app.update_links();
        assert!((percent(&app, target) - 100.0 * 64.0 / 127.0).abs() < 0.01);
    }

    #[test]
    fn relative_link_steps_and_clamps() {
        let (mut app, target) = linked_app(LinkMode::Relative(RelativeEncoding::TwosComplement));
        set_percent(&app, target, 50.0);
        send(&app, CC, 1);
        app.update_links();
        assert!((percent(&app, target) - (50.0 + 100.0 / 128.0)).abs() < 0.01);
        // 100 decodes to -28 and is held to 8 steps, 6.25 percent.
        set_percent(&app, target, 50.0);
        send(&app, CC, 100);
        app.update_links();
        assert!((percent(&app, target) - 43.75).abs() < 0.01);
        // The end of the travel holds.
        set_percent(&app, target, 99.0);
        send(&app, CC, 8);
        app.update_links();
        assert!((percent(&app, target) - 100.0).abs() < 0.01);
        set_percent(&app, target, 1.0);
        send(&app, CC, 120);
        app.update_links();
        assert!(percent(&app, target).abs() < 0.01);
    }

    #[test]
    fn linked_knob_does_not_steal_last_touched() {
        let (mut app, _) = linked_app(LinkMode::Absolute);
        let _ = parameters::take_pending_touch();
        send(&app, CC, 90);
        app.update_links();
        assert!(parameters::take_pending_touch().is_none());
    }

    #[test]
    fn linked_edit_latches_the_override() {
        let (mut app, target) = linked_app(LinkMode::Absolute);
        let ctl = parameters::control_of(&app.tracks, None, target).unwrap();
        assert!(!ctl.is_automation_overridden());
        send(&app, CC, 90);
        app.update_links();
        assert!(ctl.is_automation_overridden());
    }

    #[test]
    fn link_goes_inactive_on_plugin_replace() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let idx = app.add_empty_instrument_track();
        let target = ParameterId::PluginParam(ParameterOwner::Instrument(app.tracks[idx].id), 0);
        app.add_link(link(target, CC, LinkMode::Absolute));
        assert_eq!(app.live_routes().links, vec![(pad(&app), 0, CC)]);
        app.instrument_changed(idx);
        assert!(!app.links[0].active);
        assert!(app.live_routes().links.is_empty());
    }

    #[test]
    fn link_goes_inactive_on_track_delete() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let (keep, gone) = (
            app.add_empty_instrument_track(),
            app.add_empty_instrument_track(),
        );
        app.add_link(link(volume_of(&app, keep), CC, LinkMode::Absolute));
        app.add_link(link(volume_of(&app, gone), CC + 1, LinkMode::Absolute));
        app.remove_track(gone);
        assert!(app.links[0].active && !app.links[1].active);
        assert_eq!(app.live_routes().links, vec![(pad(&app), 0, CC)]);
    }

    fn empty_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_links_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn links_save_load_and_warn_on_missing_target() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_ports(&[PAD_PORT]);
            let idx = app.add_empty_instrument_track();
            let target = volume_of(&app, idx);
            app.add_link(link(
                target,
                CC,
                LinkMode::Relative(RelativeEncoding::SignBit),
            ));
            app.add_link(link(pan_of(&app, idx), CC + 1, LinkMode::Absolute));
            let dir = empty_dir("roundtrip");
            app.save_project_as(dir.clone()).expect("save");

            let mut reopened = app_with_ports(&[PAD_PORT]);
            reopened.open_project(dir.clone()).expect("open");
            assert_eq!(reopened.links.len(), 2);
            assert_eq!(
                reopened.links[0].mode,
                LinkMode::Relative(RelativeEncoding::SignBit)
            );
            assert_eq!(reopened.links[0].cc, CC);
            assert_eq!(reopened.links[0].device, DeviceId::new(PAD_ID));
            assert!(reopened.links[0].active);
            assert_eq!(reopened.links[0].target, volume_of(&reopened, 0));

            // A hand-edited file: one target gone, one mode unknown.
            let path = dir.join("project.json");
            let mut json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            json["links"][0]["target"]["track_id"] = 987_654.into();
            json["links"][1]["mode"] = "sideways".into();
            std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();
            let mut damaged = app_with_ports(&[PAD_PORT]);
            damaged.open_project(dir.clone()).expect("open");
            assert!(damaged.links.is_empty());
            let message = damaged.status.text().unwrap_or_default().to_string();
            assert!(message.contains("no longer resolves"), "{message}");
            assert!(message.contains("unknown mode"), "{message}");
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn absent_device_link_loads_inactive_and_reconnects() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_ports(&[PAD_PORT]);
            let idx = app.add_empty_instrument_track();
            let target = volume_of(&app, idx);
            app.add_link(link(target, CC, LinkMode::Absolute));
            let dir = empty_dir("absent");
            app.save_project_as(dir.clone()).expect("save");

            let mut reopened = app_with_ports(&[]);
            reopened.open_project(dir.clone()).expect("open");
            assert_eq!(reopened.links.len(), 1);
            let message = reopened.status.text().unwrap_or_default().to_string();
            assert!(
                !message.contains("link"),
                "an absent device is no warning: {message}"
            );
            assert!(reopened.live_routes().links.is_empty());
            reopened.midi.plug_for_test(&[PAD_PORT]);
            assert_eq!(reopened.live_routes().links, vec![(pad(&reopened), 0, CC)]);
            sync(&reopened);
            let target = volume_of(&reopened, 0);
            send(&reopened, CC, 127);
            reopened.update_links();
            assert!((percent(&reopened, target) - 100.0).abs() < 0.01);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn links_undo_one_step() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let idx = app.add_empty_instrument_track();
        let target = volume_of(&app, idx);
        app.add_link(link(target, CC, LinkMode::Absolute));
        app.set_link_mode(0, LinkMode::Relative(RelativeEncoding::BinaryOffset));
        assert!(app.links[0].mode_overridden);
        app.undo();
        assert_eq!(app.links[0].mode, LinkMode::Absolute);
        assert!(!app.links[0].mode_overridden);
        app.undo();
        assert!(app.links.is_empty());
        app.redo();
        assert_eq!(app.links.len(), 1);
        app.remove_link(0);
        assert!(app.links.is_empty());
        app.undo();
        assert_eq!(app.links.len(), 1);
    }

    #[test]
    fn linked_flag_set_on_target_control() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let idx = app.add_empty_instrument_track();
        let (volume, pan) = (volume_of(&app, idx), pan_of(&app, idx));
        let flag = |app: &SlimphonicApp, id| {
            parameters::control_of(&app.tracks, None, id)
                .unwrap()
                .is_linked()
        };
        app.add_link(link(volume, CC, LinkMode::Absolute));
        app.update_links();
        assert!(flag(&app, volume) && !flag(&app, pan));
        app.remove_link(0);
        app.update_links();
        assert!(!flag(&app, volume));
    }

    #[test]
    fn mailbox_overflow_is_counted() {
        let (mut app, _) = linked_app(LinkMode::Absolute);
        for i in 0..1100u32 {
            send(&app, CC, (i % 128) as u8);
        }
        assert_eq!(app.midi.linked_cc_dropped(), 1100 - 1024);
        app.update_links();
        let message = app.status.text().unwrap_or_default().to_string();
        assert!(
            message.contains("76 controller messages were dropped"),
            "{message}"
        );
    }
}

#[cfg(test)]
mod automation_record_tests {
    use super::*;
    use crate::audio::AudioEngine;
    use crate::audio_backend::fake::{FakeBackend, FakeDriver};
    use crate::live_events::{CapturedEvent, LiveEvent};
    use crate::midi::DeviceId;
    use crate::midi_links::LinkedCcEvent;
    use crate::parameters::strip;
    use eframe::egui;

    const PAD_PORT: &str = "Pad:Pad MIDI 1 20:0";
    const CC: u8 = 74;
    /// 120 BPM at 48 kHz: half a second a beat.
    const BASE_NS: u64 = 1_000_000_000;
    const BEAT_NS: u64 = 500_000_000;

    struct Rig {
        app: SlimphonicApp,
        track: usize,
        target: ParameterId,
        _driver: FakeDriver,
    }

    fn rig() -> Rig {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        app.midi.plug_for_test(&[PAD_PORT]);
        let track = app.add_empty_instrument_track();
        app.tracks[track].name = "Keys".to_string();
        let target = ParameterId::PluginParam(
            ParameterOwner::TrackStrip(app.tracks[track].id),
            strip::VOLUME,
        );
        app.add_link(link_to(target, CC));
        app.tempo_bpm = 120.0;
        app.recording = true;
        app.playing = true;
        app.audio
            .as_ref()
            .unwrap()
            .publish_stamp_for_test(0, 0.0, BASE_NS);
        app.update_midi_recording();
        Rig {
            app,
            track,
            target,
            _driver: driver,
        }
    }

    fn link_to(target: ParameterId, cc: u8) -> ControllerLink {
        ControllerLink {
            device: DeviceId::new("Pad:Pad MIDI 1"),
            channel: 0,
            cc,
            target,
            mode: LinkMode::Absolute,
            mode_overridden: false,
            redetect_after_ns: None,
            active: true,
        }
    }

    fn move_at(app: &mut SlimphonicApp, cc: u8, value: u8, now_ns: u64) {
        // The engine registers its own sources first, so the pad's index
        // is looked up.
        let device = app
            .midi
            .devices()
            .present_index_of(&DeviceId::new("Pad:Pad MIDI 1"))
            .unwrap();
        app.apply_linked_cc(LinkedCcEvent {
            device,
            channel: 0,
            cc,
            value,
            now_ns,
        });
    }

    /// `value` (0..127 on the CC) at song `beat` of the first block.
    fn move_at_beat(app: &mut SlimphonicApp, value: u8, beat: u64) {
        move_at(app, CC, value, BASE_NS + beat * BEAT_NS);
    }

    fn stop(app: &mut SlimphonicApp) {
        app.playing = false;
        app.update_midi_recording();
    }

    fn control(app: &SlimphonicApp, target: ParameterId) -> EffectControl {
        let master = app.audio.as_ref().map(|a| &*a.master_effects);
        parameters::control_of(&app.tracks, master, target).unwrap()
    }

    fn automation_tracks(app: &SlimphonicApp) -> Vec<usize> {
        (0..app.tracks.len())
            .filter(|&i| app.tracks[i].kind == TrackKind::Automation)
            .collect()
    }

    #[test]
    fn moves_are_recorded_at_their_song_beats() {
        let mut r = rig();
        move_at_beat(&mut r.app, 127, 5);
        let take = &r.app.takes.automation_takes[&r.target];
        assert!((take.samples[0].0 - 5.0).abs() < 1e-6, "{:?}", take.samples);
        assert!((take.samples[0].1 - 100.0).abs() < 1e-3);
    }

    #[test]
    fn move_while_stopped_records_nothing() {
        let mut r = rig();
        r.app.playing = false;
        move_at_beat(&mut r.app, 100, 1);
        assert!(r.app.takes.automation_takes.is_empty());
        let moved = control(&r.app, r.target);
        assert!(
            (percent_of(&moved) - 100.0 * 100.0 / 127.0).abs() < 0.01,
            "still moves"
        );
        r.app.playing = true;
        r.app.recording = false;
        move_at_beat(&mut r.app, 90, 2);
        assert!(r.app.takes.automation_takes.is_empty(), "record off");
    }

    #[test]
    fn knob_only_pass_still_records_automation() {
        let mut r = rig();
        move_at_beat(&mut r.app, 64, 1);
        move_at_beat(&mut r.app, 127, 5);
        stop(&mut r.app);
        assert_eq!(r.app.automation_library.len(), 1);
        assert!(r.app.midi_library.is_empty(), "no note was played");
        let said = r.app.status.text().unwrap_or_default().to_string();
        assert!(said.contains("1 automation clip"), "{said}");
    }

    #[test]
    fn new_linked_track_gets_the_target_and_no_selection_change() {
        let mut r = rig();
        let focus = r.app.selection.focus();
        move_at_beat(&mut r.app, 64, 1);
        stop(&mut r.app);
        let tracks = automation_tracks(&r.app);
        assert_eq!(tracks.len(), 1);
        let new = &r.app.tracks[tracks[0]];
        assert_eq!(new.linked_to, Some(r.app.tracks[r.track].id));
        assert_eq!(new.automation_targets, vec![r.target]);
        assert_eq!(new.automation_instances.len(), 1);
        assert_eq!(r.app.selection.focus(), focus, "live input stays put");
    }

    #[test]
    fn placement_on_exact_target_track() {
        let mut r = rig();
        let parent = r.app.tracks[r.track].id;
        let existing = r.app.add_automation_for(parent, false).unwrap();
        let idx = r.app.tracks.iter().position(|t| t.id == existing).unwrap();
        assert!(r.app.tracks[idx].add_automation_target(r.target));
        move_at_beat(&mut r.app, 64, 5);
        stop(&mut r.app);
        assert_eq!(automation_tracks(&r.app), vec![idx], "no second track");
        let inst = &r.app.tracks[idx].automation_instances;
        assert_eq!(inst.len(), 1);
        assert_eq!(inst[0].placement.start_beat, 4.0, "the first move's bar");
    }

    #[test]
    fn shared_target_track_is_warned_not_reused() {
        let mut r = rig();
        let parent = r.app.tracks[r.track].id;
        let shared = r.app.add_automation_for(parent, false).unwrap();
        let idx = r.app.tracks.iter().position(|t| t.id == shared).unwrap();
        let pan = ParameterId::PluginParam(ParameterOwner::TrackStrip(parent), strip::PAN);
        r.app.tracks[idx].add_automation_target(r.target);
        r.app.tracks[idx].add_automation_target(pan);
        move_at_beat(&mut r.app, 64, 1);
        stop(&mut r.app);
        assert_eq!(automation_tracks(&r.app).len(), 2, "a track of its own");
        assert!(
            r.app.tracks[idx].automation_instances.is_empty(),
            "left as is"
        );
        let said = r.app.status.text().unwrap_or_default().to_string();
        assert!(
            said.contains("also drives other targets, left as is"),
            "{said}"
        );
    }

    #[test]
    fn replace_trims_instances_not_library_clips() {
        let mut r = rig();
        let parent = r.app.tracks[r.track].id;
        let existing = r.app.add_automation_for(parent, false).unwrap();
        let idx = r.app.tracks.iter().position(|t| t.id == existing).unwrap();
        r.app.tracks[idx].add_automation_target(r.target);
        let old = r.app.push_library_automation_clip(Vec::new(), 16.0);
        r.app.create_automation_instance(idx, old, 0.0);
        move_at_beat(&mut r.app, 64, 5);
        stop(&mut r.app);
        let lane = &r.app.tracks[idx].automation_instances;
        let spans: Vec<(f32, f32)> = lane
            .iter()
            .map(|i| {
                (
                    i.placement.start_beat,
                    i.effective_length(&r.app.automation_library),
                )
            })
            .collect();
        assert!(spans.contains(&(0.0, 4.0)), "left part: {spans:?}");
        assert!(spans.contains(&(8.0, 8.0)), "right part: {spans:?}");
        assert!(spans.contains(&(4.0, 4.0)), "the recording: {spans:?}");
        let clip = r
            .app
            .automation_library
            .iter()
            .find(|c| c.id == old)
            .unwrap();
        assert_eq!(clip.length_beats, 16.0, "the shared clip is untouched");
        assert_eq!(r.app.automation_library.len(), 2);
    }

    #[test]
    fn recorded_parameter_stays_user_controlled_across_a_wrap() {
        let mut r = rig();
        let ctl = control(&r.app, r.target);
        let audio = r.app.audio.as_ref().unwrap();
        audio.publish_stamp_for_test(6 * 24_000, 6.0, BASE_NS);
        move_at_beat(&mut r.app, 64, 0);
        assert!(ctl.is_user_controlled());
        // The wrap: the engine ends the override epoch and the next pass
        // renders from beat 0.
        crate::automation_override::advance();
        assert!(ctl.is_automation_overridden(), "held, not handed back");
        let audio = r.app.audio.as_ref().unwrap();
        audio.publish_stamp_for_test(0, 0.0, BASE_NS + 2 * BEAT_NS);
        move_at(&mut r.app, CC, 100, BASE_NS + 3 * BEAT_NS);
        let samples = &r.app.takes.automation_takes[&r.target].samples;
        assert_eq!(samples.len(), 2);
        assert!(
            samples[1].0 < samples[0].0,
            "pass two follows pass one: {samples:?}"
        );
    }

    #[test]
    fn pre_take_value_restored_at_stop() {
        let mut r = rig();
        let ctl = control(&r.app, r.target);
        ctl.value.set(ctl.range.value_at_percent(30.0));
        move_at_beat(&mut r.app, 127, 1);
        assert!((percent_of(&ctl) - 100.0).abs() < 0.01);
        stop(&mut r.app);
        assert!(
            (percent_of(&ctl) - 30.0).abs() < 0.01,
            "{}",
            percent_of(&ctl)
        );
        let clip = &r.app.automation_library[0];
        assert!((clip.points[0].value - 30.0).abs() < 0.01, "leading point");
    }

    #[test]
    fn override_ends_at_stop_and_knob_follows() {
        let mut r = rig();
        let ctl = control(&r.app, r.target);
        move_at_beat(&mut r.app, 127, 1);
        assert!(ctl.is_user_controlled());
        stop(&mut r.app);
        assert!(!ctl.is_user_controlled());
        // The engine's Stop reset ends the epoch's override too.
        crate::automation_override::advance();
        ctl.apply_automated_percent(80.0);
        assert!((percent_of(&ctl) - 80.0).abs() < 0.01);
    }

    #[test]
    fn master_parameter_gets_free_track() {
        let mut r = rig();
        let slot = crate::effects::EffectSlot::new(
            "Test Limiter".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            vec![EffectControl::new(
                "Ceiling".to_string(),
                std::sync::Arc::new(crate::atomic_value::AtomicF32::new(0.5)),
                0.0,
                1.0,
                0.5,
            )],
            Box::new(crate::effects::NoopEffect),
            None,
        );
        let target = ParameterId::PluginParam(ParameterOwner::MasterEffect(slot.id), 0);
        r.app
            .audio
            .as_ref()
            .unwrap()
            .master_effects
            .edit(|s| s.push(slot));
        r.app.add_link(link_to(target, CC + 1));
        move_at(&mut r.app, CC + 1, 64, BASE_NS + BEAT_NS);
        stop(&mut r.app);
        let tracks = automation_tracks(&r.app);
        assert_eq!(tracks.len(), 1);
        let free = &r.app.tracks[tracks[0]];
        assert_eq!((free.parent_id, free.linked_to), (None, None));
        assert_eq!(free.automation_targets, vec![target]);
        assert_eq!(free.automation_instances.len(), 1);
    }

    #[test]
    fn midi_clip_and_automation_clip_share_one_undo_step() {
        let mut r = rig();
        let lane = r.app.tracks[r.track].id;
        let note = |event, song_beat| CapturedEvent {
            event,
            lane,
            device: 1,
            channel: 0,
            song_beat,
            frame_clock: 0,
            playing: true,
        };
        r.app.record_captured(
            note(
                LiveEvent::NoteOn {
                    note: 60,
                    velocity: 90,
                    channel: 0,
                },
                1.0,
            ),
            None,
        );
        r.app.record_captured(
            note(
                LiveEvent::NoteOff {
                    note: 60,
                    channel: 0,
                },
                2.0,
            ),
            None,
        );
        move_at_beat(&mut r.app, 64, 1);
        let depth = r.app.undo.undo_stack.len();
        stop(&mut r.app);
        assert_eq!(r.app.undo.undo_stack.len(), depth + 1, "one undo step");
        assert_eq!(r.app.midi_library.len(), 1);
        assert_eq!(r.app.automation_library.len(), 1);
        let said = r.app.status.text().unwrap_or_default().to_string();
        assert_eq!(said, "Keys take 1, 1 automation clip");
        r.app.undo();
        assert!(r
            .app
            .tracks
            .iter()
            .all(|t| { t.midi_instances.is_empty() && t.automation_instances.is_empty() }));
        assert!(automation_tracks(&r.app).is_empty());
    }
}
