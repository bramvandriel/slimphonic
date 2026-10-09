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

    fn deliver_requested_params(&mut self) {
        let request = self.core.flush_request.load(Ordering::Acquire);
        if request != self.core.flush_ack.load(Ordering::Relaxed) {
            self.flush_pending_params();
            self.core.acknowledge_flush(request);
        }
    }

    fn reactivate(&mut self, sample_rate: u32) -> bool {
        self.core
            .reactivate(sample_rate, self.max_block, &mut self.ports)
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
        if channels == 0 || !self.core.is_processing() {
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
        let flush_request = self.core.flush_request.load(Ordering::Acquire);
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
        let transport_storage =
            self.transport
                .map(|(transport, _playhead_samples)| ClapEventTransport {
                    header: ClapEventHeader {
                        size: std::mem::size_of::<ClapEventTransport>() as u32,
                        time: 0,
                        space_id: CLAP_CORE_EVENT_SPACE_ID,
                        event_type: CLAP_EVENT_TRANSPORT,
                        flags: 0,
                    },
                    flags: CLAP_TRANSPORT_HAS_TEMPO
                        | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
                        | CLAP_TRANSPORT_HAS_TIME_SIGNATURE
                        | if transport.playing {
                            CLAP_TRANSPORT_IS_PLAYING
                        } else {
                            0
                        },
                    song_pos_beats: (transport.song_pos_beats * CLAP_BEATTIME_FACTOR) as i64,
                    song_pos_seconds: 0,
                    tempo: transport.tempo_bpm as f64,
                    tempo_inc: 0.0,
                    loop_start_beats: 0,
                    loop_end_beats: 0,
                    loop_start_seconds: 0,
                    loop_end_seconds: 0,
                    bar_start: 0,
                    bar_number: 0,
                    tsig_num: transport.time_sig_num.min(u16::MAX as u32) as u16,
                    tsig_denom: transport.time_sig_den.min(u16::MAX as u32) as u16,
                });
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
        self.flush_pending_params();
    }

    /// See `flush_pending_param_changes`.
    fn flush_pending_params(&mut self) {
        unsafe {
            flush_pending_param_changes(
                &self.core,
                &self.params,
                &mut self.in_flight,
                &mut self.pending_events,
                &self.readouts,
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
    /// takes it (tests that host an effect directly).
    #[cfg(test)]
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
        let mut core = load_and_activate(
            &info.path,
            &info.plugin_id,
            &info.name,
            sample_rate,
            max_block,
        )?;
        let (params, controls) = enumerate_params(&mut core);
        let readouts = core.host_data.readouts.clone();
        let ports = core.take_ports();
        let core = Arc::new(core);
        let effect = ClapEffect {
            main_thread: Some(Box::new(ClapMainThread::new(core.clone(), params.clone()))),
            core,
            ports,
            pending_events: EventList::with_capacity(params.len() + EVENT_HEADROOM),
            in_flight: params.in_flight(),
            params,
            steady_time: 0,
            max_block,
            transport: None,
            last_process_status: AtomicI32::new(CLAP_PROCESS_CONTINUE),
            readouts,
        };

        Ok((Box::new(effect) as Box<dyn Effect>, controls))
    }
}
