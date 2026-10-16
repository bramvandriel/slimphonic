//! `ClapEffect`, the audio half of a hosted CLAP effect, and `instantiate`.

use super::*;

/// The audio half of a hosted CLAP effect: non-interleaved per-port
/// buffers, params delivered as `CLAP_EVENT_PARAM_VALUE` events. Every
/// `[audio-thread]` call goes through `&mut self`, behind the slot's
/// processor mutex.
pub struct ClapEffect {
    pub(super) core: Arc<ClapPluginCore>,
    /// The main-thread half until `take_main_thread` moves it out
    /// (`EffectSlot::new`); a test that never takes it keeps it here.
    main_thread: Option<Box<ClapMainThread>>,
    /// Every audio port's buffers, built once; the first non-main input
    /// is the sidechain, filled from `process_with_sidechain`'s argument.
    ports: PortBuffers,
    /// Reused per block, see `EventList::clear`.
    pending_events: EventList,
    /// Shared with `ClapMainThread`; see `ParamMirror`.
    params: ParamMirror,
    /// This block's queued param values, committed once the plugin has
    /// processed them; see `ParamMirror::commit`.
    in_flight: InFlight,
    steady_time: i64,
    max_block: usize,
    /// Transport state set by `Effect::set_transport` each block and
    /// forwarded as the CLAP transport event (the Recorder arms itself
    /// on play).
    transport: Option<(crate::instrument::TransportInfo, u64)>,
    /// The last `process()` return status. Not read yet (logging on error
    /// from the callback would itself be unsafe); kept for a future
    /// status-bar consumer.
    last_process_status: AtomicI32,
    /// Meter/recorder values polled after every `process()` for the GUI
    /// to read without this instance's mutex — see `plugin_readouts`.
    readouts: Arc<crate::plugin_readouts::PluginReadouts>,
}

// The buffer pointers point into the struct's own buffers and are only
// touched by whichever thread holds the slot's mutex.
unsafe impl Send for ClapEffect {}

impl Drop for ClapEffect {
    fn drop(&mut self) {
        // Dropped on the main thread, after the slot left what the audio
        // thread renders, so nothing processes the plugin any more.
        self.core.stop_processing();
    }
}

impl Effect for ClapEffect {
    fn flush_params_offline(&mut self) {
        ClapEffect::flush_pending_params_offline(self);
    }

    fn set_transport(
        &mut self,
        transport: &crate::instrument::TransportInfo,
        playhead_samples: u64,
    ) {
        self.transport = Some((*transport, playhead_samples));
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn deliver_pending_params(&mut self) {
        // Every visit, so a suspend for a restart is acknowledged even
        // with nothing to deliver.
        let may_call = self.may_call_plugin();
        let request = self.core.param_delivery.requested();
        let forced = self.core.host_data.flush_forced.load(Ordering::Acquire);
        let requested = self.core.param_delivery.is_pending() || forced;
        // Every changed value goes out, requested or not (as VST3's
        // zero-sample flush does), so a bypassed plugin follows edits and
        // automation: its state, and a curve it draws for the slot.
        // Stopped, the values stay pending.
        if may_call {
            self.flush_pending_params(forced);
        }
        if requested {
            // Acknowledged even when stopped, so a save doesn't wait out
            // its timeout.
            self.core.acknowledge_flush(request);
        }
    }

    fn reactivate(&mut self, sample_rate: u32) -> bool {
        // A finished restart's ports first: the warm-up runs on them.
        self.may_call_plugin();
        self.core
            .reactivate(sample_rate, self.max_block, &mut self.ports)
    }

    fn reset(&mut self) {
        // `[audio-thread & active]`: from the chain's panic pass on the
        // audio thread, and only while processing.
        if self.may_call_plugin() {
            unsafe {
                let plugin_ptr = self.core.plugin_ptr;
                ((*plugin_ptr).reset)(plugin_ptr);
            }
        }
    }

    fn process(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32) {
        self.process_with_sidechain(buffer, None, channels, sample_rate);
    }

    fn process_with_sidechain(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        channels: usize,
        _sample_rate: u32,
    ) {
        // Not processing (stopped for a restart, or refused one): the
        // buffer passes through dry.
        if channels == 0 || !self.may_call_plugin() {
            return;
        }
        let frame_count = (buffer.len() / channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }

        let n_in = self.ports.main_in().len();
        for (slot, buf) in self.ports.main_in().iter_mut().enumerate() {
            for (frame, buf_sample) in buf.iter_mut().enumerate().take(frame_count) {
                let base = frame * channels;
                *buf_sample = if n_in >= 2 {
                    if slot == 0 {
                        buffer[base]
                    } else {
                        *buffer.get(base + 1).unwrap_or(&buffer[base])
                    }
                } else {
                    (0..channels).map(|c| buffer[base + c]).sum::<f32>() / channels as f32
                };
            }
        }

        // Sidechain port: same per-channel fill from `sidechain`; silence
        // when unconnected, mono-downmixed on a channel-count mismatch.
        if let Some(sc_bufs) = self.ports.sidechain_in() {
            let sc_channels = sidechain
                .map(|s| {
                    if frame_count > 0 {
                        s.len() / frame_count.max(1)
                    } else {
                        0
                    }
                })
                .unwrap_or(0);
            for (slot, buf) in sc_bufs.iter_mut().enumerate() {
                for (frame, buf_sample) in buf.iter_mut().enumerate().take(frame_count) {
                    *buf_sample = match sidechain {
                        Some(sc) if sc_channels >= 2 => {
                            let base = frame * sc_channels;
                            if slot == 0 {
                                sc[base]
                            } else {
                                *sc.get(base + 1).unwrap_or(&sc[base])
                            }
                        }
                        Some(sc) if sc_channels == 1 => sc[frame],
                        _ => 0.0,
                    };
                }
            }
        }

        self.pending_events.clear();
        // Read before the atomics, so a save's request covers every host
        // change made before it (see `ClapMainThread::await_param_delivery`).
        let flush_request = self.core.param_delivery.requested();
        push_param_changes(
            &mut self.pending_events,
            &self.core.param_ids,
            &self.params,
            &mut self.in_flight,
        );
        let in_events = ClapInputEvents {
            ctx: &mut self.pending_events as *mut EventList as *mut c_void,
            size: events_size,
            get: events_get,
        };
        let out_events = ClapOutputEvents {
            ctx: Arc::as_ptr(&self.readouts) as *mut c_void,
            try_push: out_events_try_push,
        };

        // The CLAP transport event; `None` only before the first
        // `set_transport`.
        let transport_storage = self
            .transport
            .map(|(transport, _playhead_samples)| transport_event(&transport));
        let transport_ptr = match &transport_storage {
            Some(t) => t as *const ClapEventTransport as *const c_void,
            None => std::ptr::null(),
        };

        let process = ClapProcess {
            steady_time: self.steady_time,
            frames_count: frame_count as u32,
            transport: transport_ptr,
            audio_inputs: self.ports.inputs_ptr(),
            audio_outputs: self.ports.outputs_ptr(),
            audio_inputs_count: self.ports.input_count(),
            audio_outputs_count: self.ports.output_count(),
            in_events: &in_events,
            out_events: &out_events,
        };
        self.steady_time += frame_count as i64;

        let status = unsafe {
            let plugin_ptr = self.core.plugin_ptr;
            ((*plugin_ptr).process)(plugin_ptr, &process)
        };
        self.last_process_status.store(status, Ordering::Relaxed);
        self.readouts
            .set_process_failed(status == CLAP_PROCESS_ERROR);
        // A failed block may not have applied its param events, so they are
        // sent again rather than recorded as delivered.
        if status == CLAP_PROCESS_ERROR {
            self.params.discard(&mut self.in_flight);
        } else {
            self.params.commit(&mut self.in_flight);
        }
        self.core.acknowledge_flush(flush_request);
        self.publish_readouts();

        let out_bufs = self.ports.main_out();
        let n_out = out_bufs.len();
        if n_out == 0 {
            return; // no audio output port — leaves the buffer untouched
        }
        #[allow(clippy::needless_range_loop)] // `frame` also places the interleaved sample
        for frame in 0..frame_count {
            let base = frame * channels;
            if n_out >= 2 {
                if channels >= 1 {
                    buffer[base] = out_bufs[0][frame];
                }
                if channels >= 2 {
                    buffer[base + 1] = out_bufs[1][frame];
                }
                for c in 2..channels {
                    buffer[base + c] = (out_bufs[0][frame] + out_bufs[1][frame]) * 0.5;
                }
            } else {
                let v = out_bufs[0][frame];
                for c in 0..channels {
                    buffer[base + c] = v;
                }
            }
        }
    }
}

impl ClapEffect {
    #[cfg(test)]
    pub(super) fn ports(&self) -> &PortBuffers {
        &self.ports
    }

    /// Whether this half may call into the plugin now: the restart
    /// handshake's gate (which also installs a finished restart's ports,
    /// `plugin_restart::RestartHandshake::audio_gate`), then `is_processing`.
    /// First thing on every path into the plugin.
    fn may_call_plugin(&mut self) -> bool {
        let ports = &mut self.ports;
        let core = &self.core;
        core.restart.audio_gate(
            || core.stop_processing_here(),
            |handoff| std::mem::swap(ports, &mut handoff.ports),
        ) && core.is_processing()
    }

    /// Not read yet — see the field.
    #[allow(dead_code)]
    pub fn last_process_status(&self) -> i32 {
        self.last_process_status.load(Ordering::Relaxed)
    }

    /// Whether the plugin declared a second (sidechain) input port.
    pub fn has_sidechain_port(&self) -> bool {
        self.ports.has_sidechain()
    }

    pub fn context_menu_supported(&self) -> bool {
        self.core.context_menu_ext.is_some()
    }

    pub fn preset_load_supported(&self) -> bool {
        self.core.preset_load_ext.is_some()
    }

    /// See `ClapPluginCore::inject_param_value_for_test`.
    #[cfg(test)]
    pub fn inject_param_value_for_test(&mut self, index: usize, value: f32) {
        self.core
            .inject_param_value_for_test(index, value, &self.readouts);
    }

    /// Delivers every pending host-side param change now, for a save with
    /// no stream running (see `ClapMainThread::await_param_delivery` for
    /// the running case). Call only as the audio role
    /// (`run_as_audio_role`), holding this half's lock, so nothing else
    /// processes the plugin.
    pub fn flush_pending_params_offline(&mut self) {
        if self.may_call_plugin() {
            self.flush_pending_params(false);
        }
    }

    /// See `flush_pending_param_changes`.
    fn flush_pending_params(&mut self, force: bool) {
        unsafe {
            flush_pending_param_changes(
                &self.core,
                &self.params,
                &mut self.in_flight,
                &mut self.pending_events,
                &self.readouts,
                force,
            )
        }
    }

    /// The GUI's lock-free view of this instance's meter/recorder values.
    pub fn readouts(&self) -> Arc<crate::plugin_readouts::PluginReadouts> {
        self.readouts.clone()
    }

    /// Stands in for the plugin calling `host.request_callback`.
    #[cfg(test)]
    pub fn simulate_callback_request(&self) {
        unsafe { host_request_callback(&*self.core._host) }
    }

    /// The main-thread half while it is still here, before `EffectSlot::new`
    /// takes it: a saved state restored at load, tests that host an effect
    /// directly.
    pub fn main_thread_mut(&mut self) -> Option<&mut ClapMainThread> {
        self.main_thread.as_deref_mut()
    }

    /// Moves the main-thread half out for `EffectSlot::new` to own;
    /// `None` on a second call.
    pub fn take_main_thread(&mut self) -> Option<Box<ClapMainThread>> {
        self.main_thread.take()
    }

    /// Polls this plugin's own meter/recorder extensions (cheap plugin-
    /// side reads) and stores the values for the GUI — called on the
    /// audio thread right after `process()`, so the GUI never needs the
    /// instance mutex for them.
    fn publish_readouts(&self) {
        let plugin_ptr = self.core.plugin_ptr;
        if let Some(ext) = self.core.dynamics_meter_ext {
            let mut meter = ClapDynamicsMeter::default();
            let ok = unsafe { ((*ext).get)(plugin_ptr, &mut meter) };
            self.readouts
                .set_gain_reduction_db(ok.then_some(meter.gain_reduction_db));
        }
        if let Some(ext) = self.core.envelope_phase_ext {
            let mut reading = ClapEnvelopePhase::default();
            let ok = unsafe { ((*ext).get)(plugin_ptr, &mut reading) };
            self.readouts
                .set_envelope_phase(ok.then_some((reading.phase, reading.cycle_samples)));
        }
        if let Some(ext) = self.core.recorder_status_ext {
            let mut s = ClapRecorderStatus::default();
            let ok = unsafe { ((*ext).get)(plugin_ptr, &mut s) };
            self.readouts
                .set_recorder(ok.then_some(crate::plugin_readouts::RecorderReadout {
                    state: s.state,
                    frames_captured: s.frames_captured,
                    peak_level: s.peak_level,
                    overrun_count: s.overrun_count,
                    pre_roll_seconds: s.pre_roll_seconds,
                }));
        }
    }
}

/// Loads `info` as an effect: ports, params, extensions.
pub fn instantiate(
    info: &ClapPluginInfo,
    sample_rate: u32,
    max_block: usize,
) -> Result<(Box<dyn Effect>, Vec<EffectControl>), String> {
    // Eager pool init off the audio thread — see `global_thread_pool`.
    let _ = global_thread_pool();
    unsafe {
        let core = load_and_activate(
            &info.path,
            &info.plugin_id,
            &info.name,
            sample_rate,
            max_block,
        )?;
        Ok(effect_from_core(core, max_block))
    }
}

/// The effect around an activated `core`: params, ports, both halves.
pub(super) unsafe fn effect_from_core(
    mut core: ClapPluginCore,
    max_block: usize,
) -> (Box<dyn Effect>, Vec<EffectControl>) {
    let (params, controls) = enumerate_params(&mut core);
    let readouts = core.host_data.readouts.clone();
    let ports = core.take_ports();
    let core = Arc::new(core);
    let effect = ClapEffect {
        main_thread: Some(Box::new(ClapMainThread::new(core.clone(), params.clone()))),
        core,
        ports,
        pending_events: EventList::with_capacity(params.len() * 3 + EVENT_HEADROOM),
        in_flight: params.in_flight(),
        params,
        steady_time: 0,
        max_block,
        transport: None,
        last_process_status: AtomicI32::new(CLAP_PROCESS_CONTINUE),
        readouts,
    };

    (Box::new(effect) as Box<dyn Effect>, controls)
}
