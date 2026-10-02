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
    in_bufs: Vec<Vec<f32>>,
    out_bufs: Vec<Vec<f32>>,
    /// The plugin's second (sidechain) input port, empty if it declares
    /// none; filled from `process_with_sidechain`'s `sidechain` argument.
    sidechain_in_bufs: Vec<Vec<f32>>,
    sidechain_in_ptrs: Vec<*mut f32>,
    /// Raw pointers into the buffers, sized once and overwritten per
    /// block (no per-block allocation).
    in_ptrs: Vec<*mut f32>,
    out_ptrs: Vec<*mut f32>,
    /// Reused per block, see `EventList::clear`.
    pending_events: EventList,
    param_atomics: Vec<Arc<AtomicF32>>,
    /// What the plugin last received per param; see `push_param_changes`.
    last_sent: Arc<[AtomicF32]>,
    /// This block's queued param values, committed to `last_sent` once
    /// the plugin has processed them; see `commit_param_changes`.
    in_flight: Vec<(usize, f32)>,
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
        self.core.reactivate(sample_rate, self.max_block)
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

        let n_in = self.in_bufs.len();
        for (slot, buf) in self.in_bufs.iter_mut().enumerate() {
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
        let n_sc = self.sidechain_in_bufs.len();
        if n_sc > 0 {
            let sc_channels = sidechain
                .map(|s| {
                    if frame_count > 0 {
                        s.len() / frame_count.max(1)
                    } else {
                        0
                    }
                })
                .unwrap_or(0);
            for (slot, buf) in self.sidechain_in_bufs.iter_mut().enumerate() {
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

        for (dst, buf) in self.in_ptrs.iter_mut().zip(self.in_bufs.iter_mut()) {
            *dst = buf.as_mut_ptr();
        }
        for (dst, buf) in self
            .sidechain_in_ptrs
            .iter_mut()
            .zip(self.sidechain_in_bufs.iter_mut())
        {
            *dst = buf.as_mut_ptr();
        }
        for (dst, buf) in self.out_ptrs.iter_mut().zip(self.out_bufs.iter_mut()) {
            *dst = buf.as_mut_ptr();
        }

        let audio_ins = [
            ClapAudioBuffer {
                data32: self.in_ptrs.as_mut_ptr(),
                data64: std::ptr::null_mut(),
                channel_count: self.in_bufs.len() as u32,
                latency: 0,
                constant_mask: 0,
            },
            ClapAudioBuffer {
                data32: self.sidechain_in_ptrs.as_mut_ptr(),
                data64: std::ptr::null_mut(),
                channel_count: self.sidechain_in_bufs.len() as u32,
                latency: 0,
                constant_mask: 0,
            },
        ];
        let audio_inputs_count: u32 = if n_sc > 0 {
            2
        } else if n_in > 0 {
            1
        } else {
            0
        };
        let mut audio_out = ClapAudioBuffer {
            data32: self.out_ptrs.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: self.out_bufs.len() as u32,
            latency: 0,
            constant_mask: 0,
        };

        self.pending_events.clear();
        // Read before the atomics, so a save's request covers every host
        // change made before it (see `ClapMainThread::await_param_delivery`).
        let flush_request = self.core.flush_request.load(Ordering::Acquire);
        push_param_changes(
            &mut self.pending_events,
            &self.core.param_ids,
            &self.param_atomics,
            &self.last_sent,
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
            audio_inputs: if audio_inputs_count > 0 {
                audio_ins.as_ptr()
            } else {
                std::ptr::null()
            },
            audio_outputs: &mut audio_out,
            audio_inputs_count,
            audio_outputs_count: 1,
            in_events: &in_events,
            out_events: &out_events,
        };
        self.steady_time += frame_count as i64;

        unsafe {
            let plugin_ptr = self.core.plugin_ptr;
            let status = ((*plugin_ptr).process)(plugin_ptr, &process);
            self.last_process_status.store(status, Ordering::Relaxed);
            self.readouts
                .set_process_failed(status == CLAP_PROCESS_ERROR);
        }
        commit_param_changes(&mut self.in_flight, &self.last_sent);
        self.core.acknowledge_flush(flush_request);
        self.publish_readouts();

        let n_out = self.out_bufs.len();
        if n_out == 0 {
            return; // no audio output port — leaves the buffer untouched
        }
        for frame in 0..frame_count {
            let base = frame * channels;
            if n_out >= 2 {
                if channels >= 1 {
                    buffer[base] = self.out_bufs[0][frame];
                }
                if channels >= 2 {
                    buffer[base + 1] = self.out_bufs[1][frame];
                }
                for c in 2..channels {
                    buffer[base + c] = (self.out_bufs[0][frame] + self.out_bufs[1][frame]) * 0.5;
                }
            } else {
                let v = self.out_bufs[0][frame];
                for c in 0..channels {
                    buffer[base + c] = v;
                }
            }
        }
    }
}

impl ClapEffect {
    /// Not read yet — see the field.
    #[allow(dead_code)]
    pub fn last_process_status(&self) -> i32 {
        self.last_process_status.load(Ordering::Relaxed)
    }

    /// Whether the plugin declared a second (sidechain) input port.
    pub fn has_sidechain_port(&self) -> bool {
        !self.sidechain_in_bufs.is_empty()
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
                &self.param_atomics,
                &self.last_sent,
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
        let plugin_ptr = core.plugin_ptr;
        let plugin = &*plugin_ptr;

        // One main output port; input port 0 plus an optional second
        // (sidechain) input port.
        let mut in_channels = 0usize;
        let mut sidechain_channels = 0usize;
        let mut out_channels = 0usize;
        if let Some(ports) =
            query_ext::<ClapPluginAudioPorts>(plugin, plugin_ptr, CLAP_EXT_AUDIO_PORTS)
        {
            let ports = &*ports;
            let mut port_info: ClapAudioPortInfo = std::mem::zeroed();
            let in_port_count = (ports.count)(plugin_ptr, true);
            if in_port_count > 0 && (ports.get)(plugin_ptr, 0, true, &mut port_info) {
                in_channels = port_info.channel_count as usize;
            }
            if in_port_count >= 2 && (ports.get)(plugin_ptr, 1, true, &mut port_info) {
                sidechain_channels = port_info.channel_count as usize;
            }
            if (ports.count)(plugin_ptr, false) > 0
                && (ports.get)(plugin_ptr, 0, false, &mut port_info)
            {
                out_channels = port_info.channel_count as usize;
            }
        }

        let (param_atomics, last_sent, controls) = enumerate_params(&mut core);
        let readouts = core.host_data.readouts.clone();
        let core = Arc::new(core);
        let effect = ClapEffect {
            main_thread: Some(Box::new(ClapMainThread::new(
                core.clone(),
                param_atomics.clone(),
                last_sent.clone(),
            ))),
            core,
            in_bufs: vec![vec![0.0f32; max_block]; in_channels],
            out_bufs: vec![vec![0.0f32; max_block]; out_channels],
            sidechain_in_bufs: vec![vec![0.0f32; max_block]; sidechain_channels],
            sidechain_in_ptrs: vec![std::ptr::null_mut(); sidechain_channels],
            in_ptrs: vec![std::ptr::null_mut(); in_channels],
            out_ptrs: vec![std::ptr::null_mut(); out_channels],
            pending_events: EventList::with_capacity(param_atomics.len() + EVENT_HEADROOM),
            in_flight: Vec::with_capacity(param_atomics.len()),
            param_atomics,
            last_sent,
            steady_time: 0,
            max_block,
            transport: None,
            last_process_status: AtomicI32::new(CLAP_PROCESS_CONTINUE),
            readouts,
        };

        Ok((Box::new(effect) as Box<dyn Effect>, controls))
    }
}
