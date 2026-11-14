//! `Vst3Core`, the plugin instance both halves share, its saved state and
//! the audio-role `setProcessing`.

use super::*;

/// A plugin's own opaque `getState`/`setState` blobs
/// (`plans/20260920.Vst3Gui.md`'s state step): the component's is
/// always present once a plugin has ever been saved; the controller's is
/// `None` for a same-object controller sharing the component's own
/// state, or one that simply has nothing separate to save.
#[derive(Clone)]
pub(crate) struct Vst3SavedState {
    pub component: Vec<u8>,
    pub controller: Option<Vec<u8>>,
}

impl Vst3SavedState {
    /// Puts the state into a plugin in the SDK's order: `component.setState`, then
    /// `controller.setComponentState` with the same blob, then `controller.setState` with
    /// the controller's own; each call gets a fresh stream. Whether any call refused.
    /// Main thread; the caller wraps it in `while_host_loads_state`.
    pub(super) unsafe fn restore_into(
        &self,
        component_obj: *mut c_void,
        controller: Option<*mut c_void>,
    ) -> bool {
        let accepted = |r: TResult| r == K_RESULT_OK || r == K_NOT_IMPLEMENTED;
        let stream_of = |bytes: &[u8]| MemBStreamObj::new(bytes.to_vec());
        let mut refused = false;
        if !self.component.is_empty() {
            let component_vtbl = &*(*(component_obj as *const *const IComponentVtbl));
            let mut stream = stream_of(&self.component);
            let ptr = &mut stream as *mut MemBStreamObj as *mut c_void;
            refused |= !accepted((component_vtbl.set_state)(component_obj, ptr));
            if let Some(controller) = controller {
                let vtbl = &*(*(controller as *const *const IEditControllerVtbl));
                let mut stream = stream_of(&self.component);
                let ptr = &mut stream as *mut MemBStreamObj as *mut c_void;
                refused |= !accepted((vtbl.set_component_state)(controller, ptr));
            }
        }
        if let (Some(controller), Some(own)) = (controller, &self.controller) {
            let vtbl = &*(*(controller as *const *const IEditControllerVtbl));
            let mut stream = stream_of(own);
            let ptr = &mut stream as *mut MemBStreamObj as *mut c_void;
            refused |= !accepted((vtbl.set_state)(controller, ptr));
        }
        refused
    }

    /// The on-disk format (`<project>/plugins/*.vst3state`): two
    /// length-prefixed blobs back to back, the controller's own length
    /// always present (`0` doubling as "no controller state" -- an
    /// actually-empty blob is as meaningless as a missing one either
    /// way, so this never needs a separate presence flag).
    pub(crate) fn encode(&self) -> Vec<u8> {
        let controller = self.controller.as_deref().unwrap_or(&[]);
        let mut out = Vec::with_capacity(8 + self.component.len() + controller.len());
        out.extend_from_slice(&(self.component.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.component);
        out.extend_from_slice(&(controller.len() as u32).to_le_bytes());
        out.extend_from_slice(controller);
        out
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 4 {
            return None;
        }
        let comp_len = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
        let comp_end = 4usize.checked_add(comp_len)?;
        if bytes.len() < comp_end + 4 {
            return None;
        }
        let component = bytes[4..comp_end].to_vec();
        let ctrl_len = u32::from_le_bytes(bytes[comp_end..comp_end + 4].try_into().ok()?) as usize;
        let ctrl_start = comp_end + 4;
        let ctrl_end = ctrl_start.checked_add(ctrl_len)?;
        if bytes.len() < ctrl_end {
            return None;
        }
        let controller = (ctrl_len > 0).then(|| bytes[ctrl_start..ctrl_end].to_vec());
        Some(Self {
            component,
            controller,
        })
    }
}

// ============================================================
// Vst3Core — the plugin instance itself, shared by the audio half
// (`Vst3Effect`/`Vst3Instrument`) and the main-thread half (`Vst3Gui`);
// whichever drops last tears it down.
// ============================================================

pub(crate) struct Vst3Core {
    pub(super) component_obj: *mut c_void,
    pub(super) processor_obj: *mut c_void,
    pub(super) processor_vtbl: *const IAudioProcessorVtbl,
    /// The negotiated buses; the audio half and the warm-up block size
    /// their `BusBuffers` from it. Main thread only (a lock the audio
    /// thread never takes): a restart after `kIoChanged` renegotiates it,
    /// and the audio half reads its own copy in its `BusBuffers`.
    pub(super) plan: std::sync::Mutex<BusPlan>,
    /// The input bus the class was brought up with, for a renegotiation.
    pub(super) input: BusKind,
    /// The rate of the last activation, so a restart activates at it.
    sample_rate: AtomicU32,
    /// The block size every activation promises.
    pub(super) max_block: usize,
    /// `kRealtime` or `kOffline`: what `setupProcessing` and every block's
    /// `ProcessData` say. Changed only by `set_process_mode`.
    process_mode: std::sync::atomic::AtomicI32,
    /// `restartComponent`'s handshake with the audio half (`restart.rs`).
    pub(super) restart: Vst3RestartHandshake,
    /// `getTailSamples` as the last (re)activation read it, for the sleep
    /// rules (`sleep.rs`). Written on the main thread, read by the audio
    /// half.
    tail_samples: AtomicU32,
    /// A new `IMidiMapping` table (`kMidiCCAssignmentChanged`) on its way
    /// to the instrument's audio half, which retires the one it replaces;
    /// the main thread frees that at its next offer (or the core's drop).
    pub(super) midi_map: rt_handoff::Mailbox<MidiMap>,
    /// Whether `setActive(true)` / `setProcessing(true)` are in force: the
    /// audio half's gate (`may_call_plugin`), and what makes
    /// `shutdown_processing` idempotent (the GUI half runs it before it
    /// terminates the controller, and the core's own drop runs it again).
    pub(super) lifecycle: crate::plugin_lifecycle::PluginLifecycle,
    /// A save's request that pending host param changes reach the
    /// processor (`Vst3Gui::await_param_delivery`); the audio half
    /// acknowledges from `process`, or without a call when it may not make
    /// one.
    pub(super) param_delivery: crate::param_mirror::ParamDeliveryGate,
    /// What the processor reports through its output parameter changes,
    /// written by the audio half, adopted by `Vst3Gui`.
    pub(super) processor_out: ProcessorOutput,
    /// Kept alive for the instance's lifetime; never read after load.
    pub(super) _lib: Arc<LeakedLibrary>,
}

// SAFETY: COM reference counts are atomic, and each interface is called
// only on the thread the VST3 spec names for that call: `process` from
// the audio half; `getState`, `getLatencySamples` and teardown from the
// main thread (teardown's `setProcessing` through `run_as_audio_role`).
unsafe impl Send for Vst3Core {}
unsafe impl Sync for Vst3Core {}

impl Vst3Core {
    /// A core around a brought-up instance (processing, `plan` negotiated).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        component_obj: *mut c_void,
        processor_obj: *mut c_void,
        processor_vtbl: *const IAudioProcessorVtbl,
        plan: BusPlan,
        input: BusKind,
        sample_rate: u32,
        max_block: usize,
        processor_out: ProcessorOutput,
        lib: Arc<LeakedLibrary>,
    ) -> Self {
        Vst3Core {
            component_obj,
            processor_obj,
            processor_vtbl,
            plan: std::sync::Mutex::new(plan),
            input,
            sample_rate: AtomicU32::new(sample_rate),
            max_block,
            process_mode: std::sync::atomic::AtomicI32::new(PROCESS_MODE_REALTIME),
            restart: Default::default(),
            tail_samples: AtomicU32::new(0),
            midi_map: rt_handoff::Mailbox::new(),
            lifecycle: crate::plugin_lifecycle::PluginLifecycle::running(),
            param_delivery: Default::default(),
            processor_out,
            _lib: lib,
        }
    }

    /// The negotiated buses as they are now. Main thread.
    pub(super) fn plan(&self) -> BusPlan {
        self.plan.lock_ignore_poison().clone()
    }

    /// The rate of the last activation.
    pub(super) fn sample_rate(&self) -> u32 {
        self.sample_rate.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Hands a new `IMidiMapping` table to the audio half, first freeing
    /// the one it retired last time (so its next `take` isn't refused).
    /// Main thread.
    pub(super) fn offer_midi_map(&self, map: Box<MidiMap>) {
        self.midi_map.collect_retired();
        self.midi_map.offer(map);
    }

    /// `IComponent::getState`, `[main-thread]`; the spec allows it while
    /// the audio thread processes. `None` when the plugin declines.
    pub(super) fn get_component_state(&self) -> Option<Vec<u8>> {
        unsafe {
            let component_vtbl = &*(*(self.component_obj as *const *const IComponentVtbl));
            let mut state = Box::new(MemBStreamObj {
                vtbl: &MEM_BSTREAM_VTBL,
                data: Vec::new(),
                pos: 0,
            });
            let state_ptr = state.as_mut() as *mut MemBStreamObj as *mut c_void;
            if (component_vtbl.get_state)(self.component_obj, state_ptr) == K_RESULT_OK {
                Some(state.data)
            } else {
                None
            }
        }
    }

    /// What `getTailSamples` answered at the last (re)activation.
    pub(super) fn tail_samples(&self) -> u32 {
        self.tail_samples.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The mode the plugin is set up for.
    pub(super) fn process_mode(&self) -> i32 {
        self.process_mode.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Records the mode the next `setupProcessing` (a restart cycle) and
    /// every block will say.
    pub(super) fn set_process_mode(&self, mode: i32) {
        self.process_mode
            .store(mode, std::sync::atomic::Ordering::Relaxed);
    }

    /// `IAudioProcessor::process`, `[audio-thread]`.
    pub(super) unsafe fn process(&self, data: &mut ProcessData) {
        data.process_mode = self.process_mode();
        ((*self.processor_vtbl).process)(self.processor_obj, data);
    }
}

impl Vst3Core {
    /// Re-activates at a new rate: `setProcessing(false)` (audio role),
    /// `setActive(false)`, `setupProcessing`, `setActive(true)`,
    /// `setProcessing(true)` (audio role). Main thread, while nothing
    /// processes the plugin.
    pub(super) fn reactivate(&self, sample_rate: u32, max_block: usize) -> bool {
        self.sample_rate
            .store(sample_rate, std::sync::atomic::Ordering::Relaxed);
        let processor = ProcessorPtr(self.processor_obj, self.processor_vtbl);
        let component_vtbl = unsafe { &*(*(self.component_obj as *const *const IComponentVtbl)) };
        self.lifecycle.stop_as_role(move || unsafe {
            let processor = processor;
            ((*processor.1).set_processing)(processor.0, 0);
        });
        self.lifecycle.deactivate_if_active(|| unsafe {
            (component_vtbl.set_active)(self.component_obj, 0);
        });
        // A refused setup or activation leaves the plugin inactive and the
        // gate shut: nothing calls in until a later activation succeeds.
        let started = self.lifecycle.activate_and_start(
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
                (component_vtbl.set_active)(self.component_obj, 1) == K_RESULT_OK
            },
            move || unsafe {
                let processor = processor;
                let r = ((*processor.1).set_processing)(processor.0, 1);
                r == K_RESULT_OK || r == K_NOT_IMPLEMENTED
            },
        );
        if started {
            self.warm_up(sample_rate, max_block);
        }
        started
    }

    /// Whether the audio half may call into the plugin now: activated and
    /// processing. A refused reactivation leaves it so no longer, and
    /// `process` on a plugin not processing is outside the spec.
    pub(super) fn may_call_plugin(&self) -> bool {
        self.lifecycle.may_call_plugin()
    }

    /// `setProcessing(false)` then `setActive(false)`, each only if in
    /// force. Idempotent. The spec has the processor stopped before its
    /// controller goes away, and the GUI half (which drops after the audio
    /// half) is the one that terminates the controller, so it calls this
    /// first; the core's own drop calls it again, harmlessly. Main thread,
    /// while nothing processes the plugin.
    pub(super) fn shutdown_processing(&self) {
        // `set_processing_as_audio_role` brings its own audio-role thread.
        self.lifecycle.stop_here(|| unsafe {
            set_processing_as_audio_role(self.processor_obj, self.processor_vtbl, 0);
        });
        self.lifecycle.deactivate_if_active(|| unsafe {
            let component_vtbl = &*(*(self.component_obj as *const *const IComponentVtbl));
            (component_vtbl.set_active)(self.component_obj, 0);
        });
    }

    /// One silent `max_block` block through `process` on an audio-role
    /// thread, right after every (re)activation and before the audio
    /// thread can process the instance, so a plugin's lazy first-block
    /// allocations happen here. The VST3 counterpart of `clap_host`'s
    /// `ClapPluginCore::warm_up`, and harmless for the same reasons: no
    /// events or param changes, silent input, a stopped `ProcessContext`
    /// (`state` 0), which is what any host sends first after
    /// `setProcessing(true)`. Output is discarded. VST3 has no `reset`;
    /// the spec's reset point is `setProcessing(false)` ("could be used to
    /// reset some buffers (like Delay line or Reverb)"), so the block is
    /// followed by `setProcessing(false)` and `(true)` again. What the plugin reports
    /// in its output parameter changes is kept like a real block's
    /// (`ProcessorOutput::collect`): JUCE reports its parameters' values in
    /// its first block.
    pub(super) fn warm_up(&self, sample_rate: u32, max_block: usize) {
        // Every (re)activation passes here, on the main thread, the plugin
        // set up and active: the moment its tail is known.
        let tail = unsafe { ((*self.processor_vtbl).get_tail_samples)(self.processor_obj) };
        self.tail_samples
            .store(tail, std::sync::atomic::Ordering::Relaxed);
        let mut buses = BusBuffers::new(&self.plan(), max_block);
        buses.begin_block(max_block);
        let mut ctx = ProcessContext {
            sample_rate: sample_rate as f64,
            ..Default::default()
        };
        // Empty lists rather than null, as every real block passes them: u-he's plugins read
        // both without a null check and crash on this very first block otherwise.
        let mut param_changes = ParamChangesObj::new(0, 0);
        let mut output_changes = self.processor_out.new_list();
        let mut events = EventListObj {
            vtbl: &EVENT_LIST_VTBL,
            notes: Vec::new(),
        };
        // A MIDI effect's event output is on: a list, never null; the warm-up's notes are
        // nobody's and dropped (an empty list refuses them).
        let mut notes_out = NoteOutListObj::new(crate::note_log::NoteList::default());
        let output_events = if self.input == BusKind::MidiEffect {
            notes_out.as_ptr()
        } else {
            std::ptr::null_mut()
        };
        // The `BusBuffers` are never read: they stay alive because `ProcessData`
        // holds raw pointers into them.
        struct Data(ProcessData, #[allow(dead_code)] BusBuffers, ParamChangesObj);
        // Only the helper thread touches it, while this thread waits.
        unsafe impl Send for Data {}
        let mut process_data = ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: max_block as i32,
            num_inputs: 0,
            num_outputs: 0,
            inputs: std::ptr::null_mut(),
            outputs: std::ptr::null_mut(),
            input_parameter_changes: &mut param_changes as *mut ParamChangesObj as *mut c_void,
            output_parameter_changes: &mut output_changes as *mut ParamChangesObj as *mut c_void,
            input_events: &mut events as *mut EventListObj as *mut c_void,
            output_events,
            process_context: &mut ctx,
        };
        buses.attach(&mut process_data);
        let mut data = Data(process_data, buses, output_changes);
        // The list moved into `data`; point at it there.
        data.0.output_parameter_changes = &mut data.2 as *mut ParamChangesObj as *mut c_void;
        crate::audio_role::run_as_audio_role(|| {
            let data = &mut data;
            unsafe {
                self.process(&mut data.0);
                self.processor_out.collect(&mut data.2);
                ((*self.processor_vtbl).set_processing)(self.processor_obj, 0);
                ((*self.processor_vtbl).set_processing)(self.processor_obj, 1);
            }
        });
    }
}

impl Drop for Vst3Core {
    fn drop(&mut self) {
        // The component's release can end the module's last instance; see
        // `lock_module_entry`.
        let _vst3_entry_guard = crate::plugin_library::lock_module_entry();
        self.shutdown_processing();
        unsafe {
            release(self.processor_obj);
            let component_vtbl = &*(*(self.component_obj as *const *const IComponentVtbl));
            (component_vtbl.terminate)(self.component_obj);
            release(self.component_obj);
        }
    }
}

/// `IAudioProcessor::setProcessing`, which the SDK calls from the audio
/// thread, on an audio-role thread (`run_as_audio_role`): at load and at
/// teardown, when nothing processes the plugin.
pub(super) unsafe fn set_processing_as_audio_role(
    processor_obj: *mut c_void,
    processor_vtbl: *const IAudioProcessorVtbl,
    state: TBool,
) -> TResult {
    struct Processor(*mut c_void, *const IAudioProcessorVtbl);
    // Only the helper thread touches it, while the caller waits.
    unsafe impl Send for Processor {}
    let processor = Processor(processor_obj, processor_vtbl);
    crate::audio_role::run_as_audio_role(move || {
        let processor = processor;
        unsafe { ((*processor.1).set_processing)(processor.0, state) }
    })
}

/// The processor's raw pointers, for the audio-role helper thread.
#[derive(Clone, Copy)]
pub(super) struct ProcessorPtr(
    pub(super) *mut c_void,
    pub(super) *const IAudioProcessorVtbl,
);
// Only the helper thread touches it, while the caller waits.
unsafe impl Send for ProcessorPtr {}
