//! `Vst3Effect`, the audio half of a hosted VST3 effect, and `instantiate`.

use super::*;

/// Loads `info` as an effect (`load_vst3` with its audio input bus).
pub fn instantiate(
    info: &Vst3PluginInfo,
    sample_rate: u32,
    max_block: usize,
    saved_state: Option<&Vst3SavedState>,
) -> Result<(Box<dyn Effect>, Vec<EffectControl>), String> {
    // Held for the whole load; see `VST3_ENTRY_LOCK`.
    let _vst3_entry_guard = VST3_ENTRY_LOCK.lock_ignore_poison();
    unsafe {
        let loaded = load_vst3(info, sample_rate, max_block, saved_state, BusKind::Audio)?;
        let stereo_in = loaded.has_input;
        let parts = loaded.finish(sample_rate, max_block, stereo_in);
        let effect = Vst3Effect::assemble(
            parts.core,
            Some(parts.gui),
            sample_rate,
            max_block,
            stereo_in,
            parts.param_ids,
            parts.params,
        );
        Ok((Box::new(effect) as Box<dyn Effect>, parts.controls))
    }
}

// ============================================================
// Vst3Effect — the audio-thread side of one instantiated VST3 effect.
// ============================================================

pub struct Vst3Effect {
    /// The controller and every GUI-hosting object -- see `Vst3Gui`'s
    /// own doc comment. `EffectSlot::new` takes it (`take_gui_state`);
    /// `None` once taken. Before `core`, so an untaken GUI releases the
    /// controller before the component goes.
    gui: Option<Box<Vst3Gui>>,
    pub(super) core: Arc<Vst3Core>,
    sample_rate: f64,
    max_block: usize,
    stereo_in: bool,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    param_ids: Vec<u32>,
    /// What each param last delivered to the processor; see
    /// `push_param_changes`. Audio half only: `Vst3Gui` reads the
    /// controller, which the host keeps in step on the main thread
    /// (`reconcile_with_controller`).
    params: ParamMirror,
    in_flight: InFlight,
    param_changes: Box<ParamChangesObj>,
    /// Always empty: an effect is sent no events, but the list is never
    /// null (StyleGuideAndTips section 12; u-he's plugins read it
    /// unchecked).
    no_events: Box<EventListObj>,
    /// This block's transport (`set_transport`); sent with every block,
    /// stopped or not.
    ctx: ProcessContext,
}

// `ParamChangesObj` holds raw vtable pointers; it is only touched by
// whichever single thread owns this `Box<dyn Effect>` at a time.
unsafe impl Send for Vst3Effect {}

impl Vst3Effect {
    /// The audio half around a loaded `core`, its buffers and lists sized
    /// so no block grows them.
    pub(super) fn assemble(
        core: Arc<Vst3Core>,
        gui: Option<Box<Vst3Gui>>,
        sample_rate: u32,
        max_block: usize,
        stereo_in: bool,
        param_ids: Vec<u32>,
        params: ParamMirror,
    ) -> Self {
        let param_count = param_ids.len();
        Vst3Effect {
            gui,
            core,
            sample_rate: sample_rate as f64,
            max_block,
            stereo_in,
            in_l: vec![0.0; max_block],
            in_r: vec![0.0; max_block],
            out_l: vec![0.0; max_block],
            out_r: vec![0.0; max_block],
            param_ids,
            in_flight: params.in_flight(),
            params,
            param_changes: Box::new(ParamChangesObj {
                vtbl: &PARAM_CHANGES_VTBL,
                queues: Vec::with_capacity(param_count),
            }),
            no_events: Box::new(EventListObj {
                vtbl: &EVENT_LIST_VTBL,
                notes: Vec::new(),
            }),
            ctx: ProcessContext {
                sample_rate: sample_rate as f64,
                ..Default::default()
            },
        }
    }

    /// Delivers every pending host-side param change now, for a save with
    /// no stream running. Call only as the audio role (`run_as_audio_role`),
    /// holding this half's lock, so nothing else processes the plugin.
    pub(crate) fn flush_pending_params_offline(&mut self) {
        self.flush_pending_params();
    }

    fn flush_pending_params(&mut self) {
        flush_params(
            &self.core,
            &mut self.param_changes,
            &mut self.no_events,
            &self.param_ids,
            &self.params,
            &mut self.in_flight,
            self.sample_rate,
        );
    }

    pub(crate) fn take_gui_state(&mut self) -> Option<Box<Vst3Gui>> {
        self.gui.take()
    }
}

impl Effect for Vst3Effect {
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn reactivate(&mut self, sample_rate: u32) -> bool {
        self.sample_rate = sample_rate as f64;
        self.core.reactivate(sample_rate, self.max_block)
    }

    fn set_transport(&mut self, transport: &TransportInfo, playhead_samples: u64) {
        self.ctx = process_context(transport, playhead_samples, self.sample_rate);
    }

    fn deliver_requested_params(&mut self) {
        // Not processed this block (bypassed): a zero-sample flush carries
        // the pending values; an inactive plugin is not called at all.
        self.flush_pending_params();
    }

    fn process(&mut self, buffer: &mut [f32], channels: usize, _sample_rate: u32) {
        if channels == 0 {
            return;
        }
        // Inactive after a refused reactivation: the input passes dry and
        // nothing is queued, delivered or committed.
        let delivery_request = self.core.param_delivery.requested();
        if !self.core.may_call_plugin() {
            self.core.param_delivery.acknowledge(delivery_request);
            return;
        }
        let frame_count = (buffer.len() / channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }

        for frame in 0..frame_count {
            let base = frame * channels;
            self.in_l[frame] = buffer[base];
            self.in_r[frame] = if channels >= 2 {
                buffer[base + 1]
            } else {
                buffer[base]
            };
        }

        // Block-granular parameter diffing (see the module doc).
        push_param_changes(
            &mut self.param_changes,
            &self.param_ids,
            &self.params,
            &mut self.in_flight,
        );

        let mut in_ptrs = [self.in_l.as_mut_ptr(), self.in_r.as_mut_ptr()];
        let mut out_ptrs = [self.out_l.as_mut_ptr(), self.out_r.as_mut_ptr()];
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
        self.ctx.sample_rate = self.sample_rate;

        let mut data = ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: frame_count as i32,
            num_inputs: if self.stereo_in { 1 } else { 0 },
            num_outputs: 1,
            // Never null, even with no input bus counted: u-he's plugins read `inputs[0]`
            // whatever `num_inputs` says.
            inputs: &mut in_bus,
            outputs: &mut out_bus,
            input_parameter_changes: self.param_changes.as_mut() as *mut ParamChangesObj
                as *mut c_void,
            output_parameter_changes: std::ptr::null_mut(),
            input_events: self.no_events.as_mut() as *mut EventListObj as *mut c_void,
            output_events: std::ptr::null_mut(),
            process_context: &mut self.ctx,
        };

        unsafe { self.core.process(&mut data) };
        self.params.commit(&mut self.in_flight);
        self.core.param_delivery.acknowledge(delivery_request);

        for frame in 0..frame_count {
            let base = frame * channels;
            buffer[base] = self.out_l[frame];
            if channels >= 2 {
                buffer[base + 1] = self.out_r[frame];
            }
        }
    }
}
