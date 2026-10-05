//! `ClapInstrument`, the audio half of a hosted CLAP instrument, and
//! `instantiate_instrument`.

use super::*;

/// The audio half of a hosted CLAP instrument: no audio input, one
/// stereo output, notes delivered on the port/dialect `clap.note-ports`
/// reported (default: port 0, CLAP dialect). Implements
/// `instrument::Instrument`; every `[audio-thread]` call goes through
/// `&mut self`, behind `TrackHandle::instrument`.
pub struct ClapInstrument {
    core: Arc<ClapPluginCore>,
    /// The main-thread half until `take_main_thread` moves it out
    /// (`TrackHandle::set_instrument`); a test that never takes it keeps
    /// it here.
    main_thread: Option<Box<ClapMainThread>>,
    /// Note port id and dialect from `clap.note-ports`; `(0, CLAP)`
    /// without the extension.
    note_port_id: u32,
    note_dialect: u32,
    /// See `ClapEffect`.
    last_process_status: AtomicI32,
    out_bufs: Vec<Vec<f32>>,
    /// Sized once, overwritten per block.
    out_ptrs: Vec<*mut f32>,
    /// Reused per block.
    pending_events: EventList,
    /// Shared with `ClapMainThread`; see `ParamMirror`.
    params: ParamMirror,
    /// One `ParamCell` per param so `mix_callback`'s automation pass can
    /// write through `&dyn Instrument`.
    param_cells: Vec<crate::effects::ParamCell>,
    /// Param names, for `set_param_by_name` (the sample-clip scheduler's
    /// "Start Offset").
    param_names: Vec<String>,
    /// See `ClapEffect::in_flight`.
    in_flight: InFlight,
    /// Note and raw-MIDI events queued since the last `render` call,
    /// each with the intra-block sample offset it should land on (see
    /// `Instrument::note_on_at`). Plain unsynchronized state: every
    /// caller reaches it through the same outer `TrackHandle` mutex.
    /// Sorted by `(offset, seq)` at render time — CLAP requires the
    /// input event list to be time-ordered, and `seq` keeps two events
    /// at the same offset (a note-off then a retriggering note-on of the
    /// same key) in the order they were queued.
    pending: Vec<QueuedEvent>,
    /// Set by `reset`: a choke event goes out on the next `render`
    /// (`reset` alone doesn't guarantee silence).
    pending_choke: bool,
    steady_time: i64,
    max_block: usize,
    /// The Sampler playhead, polled after every `process()` for the GUI
    /// to read without this instance's mutex — see `plugin_readouts`.
    readouts: Arc<crate::plugin_readouts::PluginReadouts>,
}

/// One entry of `ClapInstrument::pending`.
struct QueuedEvent {
    offset: u32,
    seq: u32,
    kind: QueuedKind,
}

enum QueuedKind {
    Note { key: u8, velocity: u8, on: bool },
    Midi([u8; 3]),
}

impl ClapInstrument {
    fn queue(&mut self, offset: u32, kind: QueuedKind) {
        let seq = self.pending.len() as u32;
        self.pending.push(QueuedEvent { offset, seq, kind });
    }
}

// See `ClapEffect`'s `Send`.
unsafe impl Send for ClapInstrument {}

impl Drop for ClapInstrument {
    fn drop(&mut self) {
        // See `ClapEffect::drop`.
        self.core.stop_processing();
    }
}

impl crate::instrument::Instrument for ClapInstrument {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.queue(
            0,
            QueuedKind::Note {
                key: note,
                velocity,
                on: true,
            },
        );
    }

    fn note_off(&mut self, note: u8) {
        self.queue(
            0,
            QueuedKind::Note {
                key: note,
                velocity: 0,
                on: false,
            },
        );
    }

    fn note_on_at(&mut self, note: u8, velocity: u8, offset_frames: u32) {
        self.queue(
            offset_frames,
            QueuedKind::Note {
                key: note,
                velocity,
                on: true,
            },
        );
    }

    fn note_off_at(&mut self, note: u8, offset_frames: u32) {
        self.queue(
            offset_frames,
            QueuedKind::Note {
                key: note,
                velocity: 0,
                on: false,
            },
        );
    }

    fn control_change(&mut self, cc: u8, value: u8) {
        self.control_change_at(cc, value, 0);
    }

    fn pitch_bend(&mut self, value_14bit: u16) {
        self.pitch_bend_at(value_14bit, 0);
    }

    fn control_change_at(&mut self, cc: u8, value: u8, offset_frames: u32) {
        // 0xB0 = Control Change, channel 0.
        self.queue(
            offset_frames,
            QueuedKind::Midi([0xB0, cc & 0x7F, value & 0x7F]),
        );
    }

    fn pitch_bend_at(&mut self, value_14bit: u16, offset_frames: u32) {
        // 0xE0 = Pitch Bend, channel 0 — 14-bit value split LSB-first
        // per the MIDI spec.
        let v = value_14bit.min(0x3FFF);
        self.queue(
            offset_frames,
            QueuedKind::Midi([0xE0, (v & 0x7F) as u8, ((v >> 7) & 0x7F) as u8]),
        );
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

    fn param_cells(&self) -> &[crate::effects::ParamCell] {
        &self.param_cells
    }

    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        transport: &crate::instrument::TransportInfo,
    ) {
        if out_channels == 0 || !self.core.is_processing() {
            return;
        }
        let frame_count = (output.len() / out_channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }

        for (dst, buf) in self.out_ptrs.iter_mut().zip(self.out_bufs.iter_mut()) {
            *dst = buf.as_mut_ptr();
        }
        let mut audio_out = ClapAudioBuffer {
            data32: self.out_ptrs.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: self.out_bufs.len() as u32,
            latency: 0,
            constant_mask: 0,
        };

        self.pending_events.clear();
        // Params (and the choke) go out at `time: 0`, ahead of every
        // note/MIDI event: a param change queued from the same call site
        // as a note trigger (the Sampler's "Start Offset", set right
        // before a sample-clip note-on in `audio.rs`) must already be
        // applied when that note-on is processed. Notes/MIDI follow,
        // sorted by their own sample offsets. The flush request is read
        // before the atomics; see `ClapEffect::process_with_sidechain`.
        let flush_request = self.core.flush_request.load(Ordering::Acquire);
        push_param_changes(
            &mut self.pending_events,
            &self.core.param_ids,
            &self.params,
            &mut self.in_flight,
        );
        // A MIDI-dialect port gets raw `CLAP_EVENT_MIDI` bytes instead of
        // `ClapEventNote`.
        if self.pending_choke {
            self.pending_choke = false;
            // All -1: a wildcard choke for every sounding voice.
            self.pending_events.push(ClapEventNote {
                header: ClapEventHeader {
                    size: std::mem::size_of::<ClapEventNote>() as u32,
                    time: 0,
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    event_type: CLAP_EVENT_NOTE_CHOKE,
                    flags: 0,
                },
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                velocity: 0.0,
            });
        }
        // An offset past this block's end (the caller's frame count
        // exceeded `max_block`, or a late event) lands on the last frame.
        let last_frame = frame_count as u32 - 1;
        // `sort_unstable`: no allocation on the audio thread; `seq` makes
        // the order total, so instability can't reorder anything.
        self.pending
            .sort_unstable_by_key(|e| (e.offset.min(last_frame), e.seq));
        for event in self.pending.drain(..) {
            let time = event.offset.min(last_frame);
            match event.kind {
                QueuedKind::Note { key, velocity, on } => {
                    if self.note_dialect == CLAP_NOTE_DIALECT_MIDI {
                        let status = if on { 0x90 } else { 0x80 };
                        self.pending_events.push(ClapEventMidi {
                            header: ClapEventHeader {
                                size: std::mem::size_of::<ClapEventMidi>() as u32,
                                time,
                                space_id: CLAP_CORE_EVENT_SPACE_ID,
                                event_type: CLAP_EVENT_MIDI,
                                flags: 0,
                            },
                            port_index: self.note_port_id as u16,
                            data: [status, key, velocity],
                        });
                    } else {
                        self.pending_events.push(ClapEventNote {
                            header: ClapEventHeader {
                                size: std::mem::size_of::<ClapEventNote>() as u32,
                                time,
                                space_id: CLAP_CORE_EVENT_SPACE_ID,
                                event_type: if on {
                                    CLAP_EVENT_NOTE_ON
                                } else {
                                    CLAP_EVENT_NOTE_OFF
                                },
                                flags: 0,
                            },
                            note_id: -1,
                            port_index: self.note_port_id as i16,
                            channel: 0,
                            key: key as i16,
                            velocity: velocity as f64 / 127.0,
                        });
                    }
                }
                QueuedKind::Midi(data) => {
                    self.pending_events.push(ClapEventMidi {
                        header: ClapEventHeader {
                            size: std::mem::size_of::<ClapEventMidi>() as u32,
                            time,
                            space_id: CLAP_CORE_EVENT_SPACE_ID,
                            event_type: CLAP_EVENT_MIDI,
                            flags: 0,
                        },
                        port_index: 0,
                        data,
                    });
                }
            }
        }

        let in_events = ClapInputEvents {
            ctx: &mut self.pending_events as *mut EventList as *mut c_void,
            size: events_size,
            get: events_get,
        };
        let out_events = ClapOutputEvents {
            ctx: Arc::as_ptr(&self.readouts) as *mut c_void,
            try_push: out_events_try_push,
        };

        let transport_event = ClapEventTransport {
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
        };

        let process = ClapProcess {
            steady_time: self.steady_time,
            frames_count: frame_count as u32,
            transport: &transport_event as *const ClapEventTransport as *const c_void,
            audio_inputs: std::ptr::null(),
            audio_outputs: &mut audio_out,
            audio_inputs_count: 0,
            audio_outputs_count: 1,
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
        if self.core.sampler_playhead_ext.is_some() {
            let playhead = self.sampler_playhead();
            self.readouts.set_sampler_playhead(playhead);
        }
        if let Some(ext) = self.core.luthier_readouts_ext {
            let mut r = ClapLuthierReadouts::for_get();
            let ok = unsafe { ((*ext).get)(self.core.plugin_ptr, &mut r) };
            self.readouts
                .set_luthier(ok.then_some(crate::plugin_readouts::LuthierReadout {
                    voices: r.voices,
                    voice_cap: r.voice_cap,
                    budget_used_ns: r.budget_used_ns,
                    budget_ns: r.budget_ns,
                    events_dropped: r.events_dropped,
                    runaway_voices: r.runaway_voices,
                    network_resets: r.network_resets,
                    fdtd_fallbacks: r.fdtd_fallbacks,
                    hard_cuts: r.hard_cuts,
                    key_vel_detached: r.key_vel_detached,
                    key_vel_share: r.key_vel_share,
                    overload_steals: r.overload_steals,
                    sym_replacements: r.sym_replacements,
                    rattle_impacts_per_s: r.rattle_impacts_per_s,
                }));
        }

        let n_out = self.out_bufs.len();
        if n_out == 0 {
            return;
        }
        for frame in 0..frame_count {
            let base = frame * out_channels;
            if n_out >= 2 {
                let l = self.out_bufs[0][frame];
                let r = self.out_bufs[1][frame];
                if out_channels >= 1 {
                    output[base] += l * gain_l;
                }
                if out_channels >= 2 {
                    output[base + 1] += r * gain_r;
                }
                let mono = (l + r) * 0.5 * (gain_l + gain_r) * 0.5;
                for c in output
                    .iter_mut()
                    .skip(base + 2)
                    .take(out_channels.saturating_sub(2))
                {
                    *c += mono;
                }
            } else {
                let m = self.out_bufs[0][frame] * (gain_l + gain_r) * 0.5;
                for c in output.iter_mut().skip(base).take(out_channels) {
                    *c += m;
                }
            }
        }
    }

    fn reset(&mut self) {
        // `[audio-thread]`: called from the audio callback's Stop reset, or
        // from `TrackHandle::reset_offline`'s helper thread, never the main
        // thread, so thread-check already answers "audio thread".
        unsafe {
            let plugin_ptr = self.core.plugin_ptr;
            ((*plugin_ptr).reset)(plugin_ptr);
        }
        self.pending.clear();
        // A choke event on the next render: `reset` clears state but
        // doesn't guarantee audible silence.
        self.pending_choke = true;
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl ClapInstrument {
    #[allow(dead_code)]
    pub fn last_process_status(&self) -> i32 {
        self.last_process_status.load(Ordering::Relaxed)
    }
    pub fn preset_load_supported(&self) -> bool {
        self.core.preset_load_ext.is_some()
    }

    /// The GUI's lock-free view of this instance's Sampler playhead.
    pub fn readouts(&self) -> Arc<crate::plugin_readouts::PluginReadouts> {
        self.readouts.clone()
    }

    // Audio thread only: the bundled Sampler's `Sync` argument relies on it.
    fn sampler_playhead(&mut self) -> Option<f32> {
        let ext = self.core.sampler_playhead_ext?;
        let mut position = 0.0f32;
        unsafe { ((*ext).get)(self.core.plugin_ptr, &mut position) }.then_some(position)
    }

    #[cfg(test)]
    pub fn inject_param_value_for_test(&mut self, index: usize, value: f32) {
        self.core
            .inject_param_value_for_test(index, value, &self.readouts);
    }

    /// See `ClapEffect::flush_pending_params_offline`.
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

    /// Sets a param by display name — an atomic store, real-time safe.
    /// Used by the sample-clip scheduler on the audio thread for "Start
    /// Offset"; `render` emits params before notes so it applies first.
    pub fn set_param_by_name(&mut self, name: &str, value: f32) -> bool {
        if let Some(idx) = self.param_names.iter().position(|n| n == name) {
            self.params.value(idx).set(value);
            true
        } else {
            false
        }
    }

    /// The main-thread half while it is still here: between instantiation
    /// and `TrackHandle::set_instrument`, before the audio thread can see
    /// this instrument (a project load restores its state then).
    pub fn main_thread_mut(&mut self) -> Option<&mut ClapMainThread> {
        self.main_thread.as_deref_mut()
    }

    /// Moves the main-thread half out for `TrackHandle::set_instrument` to
    /// own; `None` on a second call.
    pub fn take_main_thread(&mut self) -> Option<Box<ClapMainThread>> {
        self.main_thread.take()
    }
}

/// Loads `info` as an instrument.
pub fn instantiate_instrument(
    info: &ClapPluginInfo,
    sample_rate: u32,
    max_block: usize,
) -> Result<(Box<dyn crate::instrument::Instrument>, Vec<EffectControl>), String> {
    // Eager pool init — see `global_thread_pool`.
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

        // One main stereo output port; default to stereo if the extension
        // is missing.
        let mut out_channels = 2usize;
        if let Some(ports) =
            query_ext::<ClapPluginAudioPorts>(plugin, plugin_ptr, CLAP_EXT_AUDIO_PORTS)
        {
            let ports = &*ports;
            let mut port_info: ClapAudioPortInfo = std::mem::zeroed();
            if (ports.count)(plugin_ptr, false) > 0
                && (ports.get)(plugin_ptr, 0, false, &mut port_info)
            {
                out_channels = port_info.channel_count as usize;
            }
        }

        let (params, controls) = enumerate_params(&mut core);
        let param_names: Vec<String> = controls.iter().map(|c| c.name.clone()).collect();
        let param_cells: Vec<crate::effects::ParamCell> =
            controls.iter().map(|c| c.cell()).collect();

        // `clap.note-ports`: which port id and dialect to send notes on.
        let (note_port_id, note_dialect) = {
            let mut port_id = 0u32;
            let mut dialect = CLAP_NOTE_DIALECT_CLAP;
            if let Some(ext) =
                query_ext::<ClapPluginNotePorts>(plugin, plugin_ptr, CLAP_EXT_NOTE_PORTS)
            {
                let count = ((*ext).count)(plugin_ptr, true);
                let mut info: ClapNotePortInfo = std::mem::zeroed();
                if count > 0 && ((*ext).get)(plugin_ptr, 0, true, &mut info) {
                    port_id = info.id;
                    // Prefer CLAP dialect when accepted; `preferred_dialect`
                    // is only a preference.
                    dialect = if info.supported_dialects & CLAP_NOTE_DIALECT_CLAP != 0 {
                        CLAP_NOTE_DIALECT_CLAP
                    } else {
                        info.preferred_dialect
                    };
                }
            }
            (port_id, dialect)
        };
        let readouts = core.host_data.readouts.clone();
        let core = Arc::new(core);

        let instrument = ClapInstrument {
            main_thread: Some(Box::new(ClapMainThread::new(core.clone(), params.clone()))),
            core,
            note_port_id,
            note_dialect,
            last_process_status: AtomicI32::new(CLAP_PROCESS_CONTINUE),
            out_bufs: vec![vec![0.0f32; max_block]; out_channels],
            out_ptrs: vec![std::ptr::null_mut(); out_channels],
            pending_events: EventList::with_capacity(params.len() + EVENT_HEADROOM),
            pending: Vec::with_capacity(EVENT_HEADROOM),
            in_flight: params.in_flight(),
            params,
            param_cells,
            param_names,
            pending_choke: false,
            steady_time: 0,
            max_block,
            readouts,
        };

        Ok((
            Box::new(instrument) as Box<dyn crate::instrument::Instrument>,
            controls,
        ))
    }
}
