//! V5: `restartComponent`, every flag, on the shared suspend handshake
//! (`plugin_restart.rs`, which documents the handshake itself; CLAP's
//! `request_restart` runs on the same one).
//!
//! The handler only ORs the flags into its mask and asks for
//! `ATTENTION_RESTART` (`host_objects.rs`), from any thread, `process`
//! included. The GUI's per-frame pass then calls `Vst3Gui::service_restart`,
//! which sorts them:
//!
//! - **A cycle** for `kLatencyChanged`, `kIoChanged`,
//!   `kPrefetchableSupportChanged` and `kReloadComponent`: the audio half
//!   calls `setProcessing(false)` itself at its next visit (the one call the
//!   spec allows on the processing thread); the main thread then calls
//!   `setActive(false)`, for `kIoChanged` the bus negotiation again
//!   (`setBusArrangements`, re-read), `setupProcessing`, `activateBus` (after
//!   a renegotiation) and `setActive(true)`, all `[UI-thread]`; then
//!   `setProcessing(true)` and the warm-up block on an audio-role thread. New
//!   bus buffers (only after a renegotiation) go back to the audio half
//!   through the handshake's `Mailbox`. The latency is read again after
//!   every cycle. JUCE only re-queries the latency on `kLatencyChanged`; the
//!   spec asks for the cycle, so a JUCE preset change while playing costs a
//!   few dry blocks, limited by `MAX_RESTARTS` like any restart: that is the
//!   intended cost, not a bug to "fix" back.
//! - **`kReloadComponent`** is that same cycle plus a state round trip while
//!   inactive (component `getState`, then `setState` and the controller's
//!   `setComponentState`, the host-load suppression on) and every parameter
//!   read again before the audio half resumes: JUCE's in-place way. Never a
//!   remove-and-add: the slot, its automation targets and its editor stay.
//!   The status bar says "<plugin> reloaded."
//! - **Main thread, no cycle:** `kParamValuesChanged` re-reads every value;
//!   `kParamTitlesChanged` and `kParamIDMappingChanged` re-read every
//!   `ParameterInfo` (name, flags, default); if the count or the ids moved,
//!   that is logged and handled as a reload (the control list itself stays:
//!   rebuilding it is a plugin swap); `kMidiCCAssignmentChanged` re-reads
//!   the whole `IMidiMapping` table (`midi_map.rs`) and hands it to the
//!   audio half; `kNoteExpressionChanged`, `kIoTitlesChanged`,
//!   `kRoutingInfoChanged` and `kKeyswitchChanged` have no consumer yet and
//!   are logged once per instance each.
//!
//! Requests the plugin raises during its own cycle (from `setActive`, the
//! warm-up block, its state load) are that cycle's echo: the cycle bits
//! among them are dropped (`CYCLE_RESTART_BITS`), the rest served at once.

use super::*;
use crate::plugin_gui::{RestartContext, RestartReport};

/// What a restart hands the audio half: its bus buffers, always new (the mailbox keeps
/// only the latest handoff, which may follow an untaken renegotiation), and whether its
/// input bus (audio, or an instrument's events) is on.
pub(super) struct Vst3RestartHandoff {
    pub(super) buses: BusBuffers,
    pub(super) has_input: bool,
}

/// The handshake's shared state, in `Vst3Core::restart`.
pub(crate) type Vst3RestartHandshake = crate::plugin_restart::RestartHandshake<Vst3RestartHandoff>;

/// The flags that need a deactivate/activate cycle; also what a finished
/// cycle (or a bring-up) drops from the requests raised meanwhile.
pub(super) const CYCLE_RESTART_BITS: i32 = RESTART_RELOAD_COMPONENT
    | RESTART_IO_CHANGED
    | RESTART_LATENCY_CHANGED
    | RESTART_PREFETCHABLE_SUPPORT_CHANGED;

/// Acknowledged, nothing to re-read yet (no consumer in this host).
const ACKNOWLEDGED_ONLY_BITS: i32 = RESTART_NOTE_EXPRESSION_CHANGED
    | RESTART_IO_TITLES_CHANGED
    | RESTART_ROUTING_INFO_CHANGED
    | RESTART_KEYSWITCH_CHANGED;

/// How a cycle went.
pub(super) struct CycleResult {
    /// Active and processing again.
    pub(super) started: bool,
    /// The (new) plan feeds a sidechain bus.
    pub(super) has_sidechain: bool,
}

impl Vst3Core {
    /// `setProcessing(false)`, if processing, on this thread, which is the
    /// audio thread: the audio half suspending for a restart.
    pub(super) fn stop_processing_here(&self) {
        self.lifecycle.stop_here(|| unsafe {
            ((*self.processor_vtbl).set_processing)(self.processor_obj, 0);
        });
    }

    /// `setProcessing(false)` then `setProcessing(true)` on this thread,
    /// the audio thread, while processing: what the SDK names as the way to
    /// clear a plugin's buffers ("like Delay line or Reverb") without a
    /// deactivation. The lifecycle stays processing throughout.
    pub(super) fn cycle_processing_here(&self) {
        unsafe {
            ((*self.processor_vtbl).set_processing)(self.processor_obj, 0);
            ((*self.processor_vtbl).set_processing)(self.processor_obj, 1);
        }
    }

    /// `setProcessing(false)`, if processing, on an audio-role thread; the
    /// caller guarantees nothing processes the plugin.
    pub(super) fn stop_processing_as_role(&self) {
        self.lifecycle.stop_here(|| unsafe {
            set_processing_as_audio_role(self.processor_obj, self.processor_vtbl, 0);
        });
    }

    /// The cycle, main thread, with processing already stopped and the audio
    /// half staying out (`RestartHandshake::run`): `setActive(false)`,
    /// `while_inactive` (a reload's state round trip), for `io_changed` the
    /// bus negotiation, `setupProcessing`, `activateBus` (after a
    /// negotiation), `setActive(true)`, then `setProcessing(true)` and the
    /// warm-up on an audio-role thread. A refusal anywhere leaves the plugin
    /// inactive (or active and stopped) and the gate shut.
    pub(super) fn restart_cycle(
        &self,
        io_changed: bool,
        while_inactive: impl FnOnce(),
    ) -> (Vst3RestartHandoff, CycleResult) {
        let component_vtbl = unsafe { &*(*(self.component_obj as *const *const IComponentVtbl)) };
        self.lifecycle.deactivate_if_active(|| unsafe {
            (component_vtbl.set_active)(self.component_obj, 0);
        });
        while_inactive();

        let mut plan = self.plan();
        let mut servable = true;
        if io_changed {
            match unsafe {
                bus_layout::negotiate(self.component_obj, self.processor_obj, self.input)
            } {
                Ok(new_plan) => plan = new_plan,
                Err(message) => {
                    eprintln!("[vst3] after an I/O change: {message}; left inactive");
                    servable = false;
                }
            }
        }
        let sample_rate = self.sample_rate();
        let max_block = self.max_block;
        let processor = ProcessorPtr(self.processor_obj, self.processor_vtbl);
        let started = servable
            && self.lifecycle.activate_and_start(
                || unsafe {
                    let mut setup = ProcessSetup {
                        process_mode: self.process_mode(),
                        symbolic_sample_size: SAMPLE_SIZE_32,
                        max_samples_per_block: max_block as i32,
                        sample_rate: sample_rate as f64,
                    };
                    if ((*self.processor_vtbl).setup_processing)(self.processor_obj, &mut setup)
                        != K_RESULT_OK
                    {
                        return false;
                    }
                    if io_changed {
                        if let Err(message) =
                            bus_layout::activate_buses(self.component_obj, &mut plan, self.input)
                        {
                            eprintln!("[vst3] after an I/O change: {message}");
                            return false;
                        }
                    }
                    (component_vtbl.set_active)(self.component_obj, 1) == K_RESULT_OK
                },
                move || unsafe {
                    let processor = processor;
                    let r = ((*processor.1).set_processing)(processor.0, 1);
                    r == K_RESULT_OK || r == K_NOT_IMPLEMENTED
                },
            );
        let has_input = plan.has_input(self.input);
        let has_sidechain = plan.sidechain > 0;
        let buses = BusBuffers::new(&plan, max_block);
        *self.plan.lock_ignore_poison() = plan;
        if started {
            self.warm_up(sample_rate, max_block);
        }
        (
            Vst3RestartHandoff { buses, has_input },
            CycleResult {
                started,
                has_sidechain,
            },
        )
    }
}

impl Vst3Gui {
    /// Takes every `restartComponent` flag raised since the last look.
    fn take_restart_flags(&self) -> i32 {
        let handler = unsafe { &*(self.host_handler_ptr as *const HostComponentHandlerObj) };
        handler
            .restart_flags
            .swap(0, std::sync::atomic::Ordering::AcqRel)
    }

    /// Puts flags back without asking for a frame.
    fn keep_restart_flags(&self, flags: i32) {
        let handler = unsafe { &*(self.host_handler_ptr as *const HostComponentHandlerObj) };
        handler
            .restart_flags
            .fetch_or(flags, std::sync::atomic::Ordering::AcqRel);
    }

    /// Puts flags back, for a restart that couldn't start this frame.
    fn return_restart_flags(&self, flags: i32) {
        self.keep_restart_flags(flags);
        self.readouts
            .request_attention(crate::plugin_readouts::ATTENTION_RESTART);
    }

    /// The flags handled on the main thread with no cycle; `true` when the
    /// parameter list itself moved and a reload is wanted.
    fn handle_live_restart_flags(&mut self, flags: i32) -> bool {
        let mut wants_reload = false;
        if flags & (RESTART_PARAM_TITLES_CHANGED | RESTART_PARAM_ID_MAPPING_CHANGED) != 0
            && !self.reread_param_infos()
        {
            eprintln!(
                "[vst3] {}: its parameter list changed (count or ids); reloading it, \
                 the host's controls stay as they were",
                self.name
            );
            wants_reload = true;
        }
        if flags & (RESTART_PARAM_VALUES_CHANGED | RESTART_PARAM_ID_MAPPING_CHANGED) != 0 {
            unsafe { self.resync_all_from_controller() };
        }
        if flags & RESTART_MIDI_CC_ASSIGNMENT_CHANGED != 0 {
            self.refresh_midi_mapping();
        }
        let new_acks = flags & ACKNOWLEDGED_ONLY_BITS & !self.acknowledged_restart_bits;
        if new_acks != 0 {
            self.acknowledged_restart_bits |= new_acks;
            eprintln!(
                "[vst3] {}: restartComponent({new_acks:#x}) acknowledged; nothing in this \
                 host reads it yet",
                self.name
            );
        }
        wants_reload
    }

    /// Re-reads every `ParameterInfo` into its control (name, flags,
    /// default; the range stays 0..1). `false`, touching nothing, when the
    /// count or an id differs from the list the controls were built from.
    fn reread_param_infos(&mut self) -> bool {
        let Some(controller) = self.controller_obj else {
            return true;
        };
        unsafe {
            let vtbl = &*(*(controller as *const *const IEditControllerVtbl));
            let count = (vtbl.get_parameter_count)(controller);
            if count < 0 || count as usize != self.param_ids.len() {
                return false;
            }
            let mut infos = Vec::with_capacity(count as usize);
            for i in 0..count {
                let mut info = ParameterInfo::default();
                if (vtbl.get_parameter_info)(controller, i, &mut info) != K_RESULT_OK
                    || info.id != self.param_ids[i as usize]
                {
                    return false;
                }
                infos.push(info);
            }
            let units = UnitNames::query(controller);
            // A title change may come with new value texts.
            self.param_text.clear();
            for (control, info) in self.controls.iter().zip(&infos) {
                let default = info.default_normalized_value as f32;
                let default = if default.is_finite() {
                    default.clamp(0.0, 1.0)
                } else {
                    control.default()
                };
                let name = char16_to_string(&info.title);
                control.set_info(&name, control_meta(info, &name, &units), 0.0, 1.0, default);
            }
        }
        self.hide_midi_targets();
        true
    }

    /// Asks `IMidiMapping` for the whole table again and hands it to the
    /// audio half (`Vst3Core::offer_midi_map`).
    fn refresh_midi_mapping(&mut self) {
        let map = self.query_midi_map();
        if let Some(core) = &self.core {
            core.offer_midi_map(map);
        }
    }

    /// A reload's state round trip, while the plugin is inactive: the
    /// component's own state back into it and into the controller, with the
    /// plugin's own dirty signals ignored (it is the host's doing).
    fn reload_state(&mut self, core: &Vst3Core) {
        let Some(state) = core.get_component_state() else {
            eprintln!("[vst3] {}: gave no state to reload", self.name);
            return;
        };
        let state = Vst3SavedState {
            component: state,
            controller: None,
        };
        self.while_host_loads_state(|gui| unsafe {
            let refused = state.restore_into(core.component_obj, gui.controller_obj);
            if refused {
                crate::plugin_log::global_log().push(
                    clap_abi::CLAP_LOG_WARNING,
                    &crate::plugin_log::LogName::new(&gui.name),
                    b"refused its own state while reloading",
                );
            }
        });
    }

    /// `NativeGui::set_render_offline` for VST3: `kOffline` is a
    /// `setupProcessing` mode, so a change runs the restart cycle with the
    /// new mode (the plugin passes dry or silent for it) and every block's
    /// `ProcessData` says it from then on. Not counted by the restart
    /// limiter: the host asked for it. A busy audio lock with no audio
    /// thread to answer leaves the mode as it was.
    pub(super) fn switch_render_mode(
        &mut self,
        offline: bool,
        ctx: &RestartContext,
    ) -> crate::plugin_gui::RenderSwitch {
        let none = crate::plugin_gui::RenderSwitch::default();
        let Some(core) = self.core.clone() else {
            return none;
        };
        let before = core.process_mode();
        let mode = if offline {
            PROCESS_MODE_OFFLINE
        } else {
            PROCESS_MODE_REALTIME
        };
        if before == mode {
            return none;
        }
        core.set_process_mode(mode);
        let Some(result) = core.restart.run(
            ctx,
            || core.stop_processing_as_role(),
            || core.restart_cycle(false, || {}),
        ) else {
            core.set_process_mode(before);
            // A phase that is not back at idle means the audio half stopped the plugin during
            // the last wait: the restart is owed. At idle nothing changed, and the mode is back.
            if !core.restart.phase_is(crate::plugin_restart::IDLE) {
                self.return_restart_flags(RESTART_LATENCY_CHANGED);
            }
            return none;
        };
        let during = self.take_restart_flags() & !CYCLE_RESTART_BITS;
        self.handle_live_restart_flags(during);
        self.readouts
            .take_attention_bit(crate::plugin_readouts::ATTENTION_RESTART);
        let latency = crate::plugin_gui::NativeGui::query_latency(self);
        let has_sidechain = result.has_sidechain;
        crate::plugin_gui::RenderSwitch {
            hard_realtime: false,
            restart: Some(if result.started {
                RestartReport::Restarted {
                    latency,
                    has_sidechain,
                }
            } else {
                RestartReport::Refused { has_sidechain }
            }),
        }
    }

    /// `NativeGui::service_restart` for VST3; see the module comment.
    pub(super) fn restart(&mut self, ctx: &RestartContext) -> Option<RestartReport> {
        // Edits queued before the request go first, so a resync below wins.
        unsafe { self.apply_pending_component_edits() };
        let flags = self.take_restart_flags();
        let mut cycle_bits = flags & CYCLE_RESTART_BITS;
        if self.handle_live_restart_flags(flags) {
            cycle_bits |= RESTART_RELOAD_COMPONENT;
        }
        if cycle_bits == 0 {
            return None;
        }
        // A synthetic GUI with no plugin behind it has nothing to cycle.
        let core = self.core.clone()?;
        if let Err(report) = self.restart_limiter.admit_or_report("vst3", &self.name) {
            // Kept for the owed restart (no attention: that would count as asking again).
            self.keep_restart_flags(cycle_bits);
            return report;
        }
        let reload = cycle_bits & RESTART_RELOAD_COMPONENT != 0;
        let io_changed = cycle_bits & RESTART_IO_CHANGED != 0;
        let Some(result) = core.restart.run(
            ctx,
            || core.stop_processing_as_role(),
            || {
                let cycled = core.restart_cycle(io_changed, || {
                    if reload {
                        self.reload_state(&core);
                    }
                });
                if reload {
                    // Inside the suspended window: the controls hold the
                    // reloaded values before the audio half sends any.
                    unsafe { self.resync_all_from_controller() };
                }
                cycled
            },
        ) else {
            // The audio lock was busy and no audio thread answered.
            self.return_restart_flags(cycle_bits);
            return None;
        };
        self.restart_limiter.record(std::time::Instant::now());
        // The cycle's own requests: its echo is dropped, the rest served.
        let during = self.take_restart_flags() & !CYCLE_RESTART_BITS;
        self.handle_live_restart_flags(during);
        self.readouts
            .take_attention_bit(crate::plugin_readouts::ATTENTION_RESTART);
        let latency = crate::plugin_gui::NativeGui::query_latency(self);
        let has_sidechain = result.has_sidechain;
        Some(if !result.started {
            eprintln!(
                "[vst3] {}: refused to activate or start processing after a restart",
                self.name
            );
            RestartReport::Refused { has_sidechain }
        } else if reload {
            RestartReport::Reloaded {
                latency,
                has_sidechain,
            }
        } else {
            RestartReport::Restarted {
                latency,
                has_sidechain,
            }
        })
    }
}

#[cfg(test)]
#[path = "restart_tests.rs"]
pub(super) mod tests;
