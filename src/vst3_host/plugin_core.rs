//! `Vst3Core`, the plugin instance both halves share, its saved state and
//! the audio-role `setProcessing`.

use super::*;
use std::sync::atomic::Ordering::Relaxed;

/// A plugin's own opaque `getState`/`setState` blobs
/// (`plans/20260920.Vst3Gui.md`'s state step): the component's is
/// always present once a plugin has ever been saved; the controller's is
/// `None` for a same-object controller sharing the component's own
/// state, or one that simply has nothing separate to save.
pub(crate) struct Vst3SavedState {
    pub component: Vec<u8>,
    pub controller: Option<Vec<u8>>,
}

impl Vst3SavedState {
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
    /// Whether the audio half hands the plugin a stereo input bus (an
    /// effect with one); the warm-up block matches it.
    pub(super) stereo_in: bool,
    /// Whether `setActive(true)` / `setProcessing(true)` are in force, so
    /// `shutdown_processing` is idempotent: the GUI half runs it before it
    /// terminates the controller, and the core's own drop runs it again.
    pub(super) active: std::sync::atomic::AtomicBool,
    pub(super) processing: std::sync::atomic::AtomicBool,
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

    /// `IAudioProcessor::process`, `[audio-thread]`.
    pub(super) unsafe fn process(&self, data: &mut ProcessData) {
        ((*self.processor_vtbl).process)(self.processor_obj, data);
    }
}

impl Vst3Core {
    /// Re-activates at a new rate: `setProcessing(false)` (audio role),
    /// `setActive(false)`, `setupProcessing`, `setActive(true)`,
    /// `setProcessing(true)` (audio role). Main thread, while nothing
    /// processes the plugin.
    pub(super) fn reactivate(&self, sample_rate: u32, max_block: usize) -> bool {
        unsafe {
            set_processing_as_audio_role(self.processor_obj, self.processor_vtbl, 0);
            let component_vtbl = &*(*(self.component_obj as *const *const IComponentVtbl));
            (component_vtbl.set_active)(self.component_obj, 0);
            self.active.store(false, Relaxed);
            self.processing.store(false, Relaxed);
            let mut setup = ProcessSetup {
                process_mode: 0,
                symbolic_sample_size: SAMPLE_SIZE_32,
                max_samples_per_block: max_block as i32,
                sample_rate: sample_rate as f64,
            };
            let set_up = ((*self.processor_vtbl).setup_processing)(self.processor_obj, &mut setup)
                == K_RESULT_OK;
            let active = (component_vtbl.set_active)(self.component_obj, 1) == K_RESULT_OK;
            set_processing_as_audio_role(self.processor_obj, self.processor_vtbl, 1);
            self.active.store(active, Relaxed);
            self.processing.store(true, Relaxed);
            if set_up && active {
                self.warm_up(sample_rate, max_block);
            }
            set_up && active
        }
    }

    /// `setProcessing(false)` then `setActive(false)`, each only if in
    /// force. Idempotent. The spec has the processor stopped before its
    /// controller goes away, and the GUI half (which drops after the audio
    /// half) is the one that terminates the controller, so it calls this
    /// first; the core's own drop calls it again, harmlessly. Main thread,
    /// while nothing processes the plugin.
    pub(super) fn shutdown_processing(&self) {
        unsafe {
            if self.processing.swap(false, Relaxed) {
                set_processing_as_audio_role(self.processor_obj, self.processor_vtbl, 0);
            }
            if self.active.swap(false, Relaxed) {
                let component_vtbl = &*(*(self.component_obj as *const *const IComponentVtbl));
                (component_vtbl.set_active)(self.component_obj, 0);
            }
        }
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
    /// followed by `setProcessing(false)` and `(true)` again.
    pub(super) fn warm_up(&self, sample_rate: u32, max_block: usize) {
        let mut buffers = vec![vec![0.0f32; max_block]; 4];
        let [in_l, in_r, out_l, out_r] = &mut buffers[..] else {
            unreachable!()
        };
        let mut in_ptrs = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
        let mut out_ptrs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        let mut in_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers32: in_ptrs.as_mut_ptr(),
        };
        let mut out_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers32: out_ptrs.as_mut_ptr(),
        };
        let mut ctx = ProcessContext {
            sample_rate: sample_rate as f64,
            ..Default::default()
        };
        // Empty lists rather than null, as every real block passes them: u-he's plugins read
        // both without a null check and crash on this very first block otherwise.
        let mut param_changes = ParamChangesObj {
            vtbl: &PARAM_CHANGES_VTBL,
            queues: Vec::new(),
        };
        let mut events = EventListObj {
            vtbl: &EVENT_LIST_VTBL,
            notes: Vec::new(),
        };
        struct Data(ProcessData);
        // Only the helper thread touches it, while this thread waits.
        unsafe impl Send for Data {}
        let mut data = Data(ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: max_block as i32,
            num_inputs: i32::from(self.stereo_in),
            num_outputs: 1,
            // Never null, even with no input bus counted: u-he's plugins read `inputs[0]`
            // whatever `num_inputs` says.
            inputs: &mut in_bus,
            outputs: &mut out_bus,
            input_parameter_changes: &mut param_changes as *mut ParamChangesObj as *mut c_void,
            output_parameter_changes: std::ptr::null_mut(),
            input_events: &mut events as *mut EventListObj as *mut c_void,
            output_events: std::ptr::null_mut(),
            process_context: &mut ctx,
        });
        crate::audio_role::run_as_audio_role(|| {
            let data = &mut data;
            unsafe {
                self.process(&mut data.0);
                ((*self.processor_vtbl).set_processing)(self.processor_obj, 0);
                ((*self.processor_vtbl).set_processing)(self.processor_obj, 1);
            }
        });
    }
}

impl Drop for Vst3Core {
    fn drop(&mut self) {
        // The component's release can end the module's last instance; see
        // `VST3_ENTRY_LOCK`.
        let _vst3_entry_guard = VST3_ENTRY_LOCK.lock_ignore_poison();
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
