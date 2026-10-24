//! `ClapInstrument`, the audio half of a hosted CLAP instrument, and
//! `instantiate_instrument`.

use super::*;

/// The audio half of a hosted CLAP instrument: no audio input, one
/// stereo output, notes delivered on the port/dialect `clap.note-ports`
/// reported (default: port 0, CLAP dialect). Implements
/// `instrument::Instrument`; every `[audio-thread]` call goes through
/// `&mut self`, behind `TrackHandle::instrument`.
pub struct ClapInstrument {
    pub(super) core: Arc<ClapPluginCore>,
    /// The main-thread half until `take_main_thread` moves it out
    /// (`TrackHandle::set_instrument`); a test that never takes it keeps
    /// it here.
    main_thread: Option<Box<ClapMainThread>>,
    /// The first note input port's dialect from `clap.note-ports`; CLAP
    /// without the extension. Notes go to that port, by its *index* (0),
    /// never its id.
    note_dialect: u32,
    /// See `ClapEffect`.
    last_process_status: AtomicI32,
    /// Whether the plugin sleeps, and what wakes it (`sleep.rs`).
    sleep: AudioSleep,
    /// Every audio port's buffers, built once; see `PortBuffers`.
    ports: PortBuffers,
    /// Reused per block.
    pending_events: EventList,
    /// Shared with `ClapMainThread`; see `ParamMirror`.
    pub(super) params: ParamMirror,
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
    /// The notes sent and not yet released: while any is held the plugin
    /// isn't let sleep on `CONTINUE_IF_NOT_QUIET` or `TAIL`
    /// (`plugin_sleep::HeldNotes`).
    held: crate::plugin_sleep::HeldNotes,
    steady_time: i64,
    max_block: usize,
    /// The Sampler playhead, polled after every `process()` for the GUI
    /// to read without this instance's mutex — see `plugin_readouts`.
    pub(super) readouts: Arc<crate::plugin_readouts::PluginReadouts>,
}

/// One entry of `ClapInstrument::pending`.
struct QueuedEvent {
    offset: u32,
    seq: u32,
    /// Played by a person just now, not read from a clip: sent with
    /// `CLAP_EVENT_IS_LIVE`.
    live: bool,
    kind: QueuedKind,
}

enum QueuedKind {
    Note {
        key: u8,
        velocity: u8,
        channel: u8,
        on: bool,
    },
    Midi([u8; 3]),
    /// A `CLAP_EVENT_NOTE_EXPRESSION` for the note on `key`; `value` is
    /// already in CLAP's range for `expression_id`.
    Expression {
        key: u8,
        channel: u8,
        note_id: i32,
        expression_id: i32,
        value: f64,
    },
}

/// Notes go to the first note input port: `port_index` is a port's position
/// in the `clap.note-ports` enumeration, not its id.
const NOTE_PORT_INDEX: i16 = 0;

impl ClapInstrument {
    #[cfg(test)]
    pub(super) fn ports(&self) -> &PortBuffers {
        &self.ports
    }

    /// Whether the plugin sleeps now.
    #[cfg(test)]
    pub(super) fn is_asleep_for_test(&self) -> bool {
        self.core.is_asleep()
    }

    /// Never lets the plugin sleep: a reference render for the tests and
    /// the idle bench.
    #[cfg(test)]
    pub(super) fn forbid_sleep_for_test(&mut self) {
        self.sleep.never = true;
    }

    #[cfg(test)]
    pub(super) fn note_dialect_for_test(&self) -> u32 {
        self.note_dialect
    }

    /// See `ClapEffect::may_call_plugin`; a restart also brings the note
    /// dialect its note ports now declare.
    fn may_call_plugin(&mut self) -> bool {
        let ports = &mut self.ports;
        let note_dialect = &mut self.note_dialect;
        let sleep = &mut self.sleep;
        let readouts = &self.readouts;
        let core = &self.core;
        core.restart.audio_gate(
            || core.stop_processing_here(),
            |handoff| {
                std::mem::swap(ports, &mut handoff.ports);
                *note_dialect = handoff.note_dialect;
                // The restart left the plugin awake.
                sleep.clear(readouts);
            },
        ) && core.is_processing()
    }

    fn queue(&mut self, offset: u32, live: bool, kind: QueuedKind) {
        let seq = self.pending.len() as u32;
        self.pending.push(QueuedEvent {
            offset,
            seq,
            live,
            kind,
        });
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
    fn flush_params_offline(&mut self) {
        ClapInstrument::flush_pending_params_offline(self);
    }

    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }

    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }

    fn note_on_at(&mut self, note: u8, velocity: u8, channel: u8, offset_frames: u32, live: bool) {
        self.queue(
            offset_frames,
            live,
            QueuedKind::Note {
                key: note,
                velocity,
                channel: channel & 0x0F,
                on: true,
            },
        );
    }

    fn note_off_at(&mut self, note: u8, velocity: u8, channel: u8, offset_frames: u32, live: bool) {
        self.queue(
            offset_frames,
            live,
            QueuedKind::Note {
                key: note,
                velocity,
                channel: channel & 0x0F,
                on: false,
            },
        );
    }

    fn note_expression_at(
        &mut self,
        note: u8,
        channel: u8,
        note_id: i32,
        kind: crate::midi_clip::NoteExpressionKind,
        value: f32,
        offset_frames: u32,
    ) {
        use crate::midi_clip::NoteExpressionKind as K;
        // CLAP's pan is 0..1 (0.5 centre); tuning is semitones, pressure 0..1.
        let (expression_id, value) = match kind {
            K::Pan => (CLAP_NOTE_EXPRESSION_PAN, (value as f64 + 1.0) / 2.0),
            K::Tuning => (CLAP_NOTE_EXPRESSION_TUNING, value as f64),
            K::Pressure => (CLAP_NOTE_EXPRESSION_PRESSURE, value as f64),
        };
        self.queue(
            offset_frames,
            false,
            QueuedKind::Expression {
                key: note,
                channel: channel & 0x0F,
                note_id,
                expression_id,
                value,
            },
        );
    }

    fn control_change(&mut self, cc: u8, value: u8) {
        self.control_change_at(cc, value, 0, 0, false);
    }

    fn pitch_bend(&mut self, value_14bit: u16) {
        self.pitch_bend_at(value_14bit, 0, 0, false);
    }

    fn control_change_at(
        &mut self,
        cc: u8,
        value: u8,
        channel: u8,
        offset_frames: u32,
        live: bool,
    ) {
        // 0xB0 = Control Change.
        self.queue(
            offset_frames,
            live,
            QueuedKind::Midi([0xB0 | (channel & 0x0F), cc & 0x7F, value & 0x7F]),
        );
    }

    fn pitch_bend_at(&mut self, value_14bit: u16, channel: u8, offset_frames: u32, live: bool) {
        // 0xE0 = Pitch Bend; the 14-bit value is split LSB-first per the
        // MIDI spec.
        let v = value_14bit.min(0x3FFF);
        self.queue(
            offset_frames,
            live,
            QueuedKind::Midi([
                0xE0 | (channel & 0x0F),
                (v & 0x7F) as u8,
                ((v >> 7) & 0x7F) as u8,
            ]),
        );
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
        let started = self
            .core
            .reactivate(sample_rate, self.max_block, &mut self.ports);
        self.sleep.clear(&self.readouts);
        started
    }

    fn param_cells(&self) -> &[crate::effects::ParamCell] {
        &self.param_cells
    }

    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        transport: &crate::instrument::TransportInfo,
    ) {
        if out_channels == 0 {
            return;
        }
        // Stopped for a restart (or a refused one): silent, and what was
        // queued for it is dropped; its voices end with the deactivation.
        if !self.may_call_plugin() {
            self.pending.clear();
            self.held.clear();
            self.sleep.clear(&self.readouts);
            return;
        }
        let frame_count = (output.len() / out_channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }
        let wake_requested = self.sleep.wake_requested(
            &self.core,
            Some(crate::plugin_sleep::TransportKey::of(transport)),
        );

        self.pending_events.clear();
        // Params (and the choke) go out at `time: 0`, ahead of every
        // note/MIDI event: a param change queued from the same call site
        // as a note trigger (the Sampler's "Start Offset", set right
        // before a sample-clip note-on in `audio.rs`) must already be
        // applied when that note-on is processed. Notes/MIDI follow,
        // sorted by their own sample offsets. The flush request is read
        // before the atomics; see `ClapEffect::process_with_sidechain`.
        let flush_request = self.core.param_delivery.requested();
        push_param_changes(
            &mut self.pending_events,
            &self.core.param_ids,
            &self.params,
            &mut self.in_flight,
        );
        // No param event queued yet: notes and MIDI add theirs below, `pending` tells them.
        let params_idle = self.pending_events.is_empty();
        if self.core.is_asleep() {
            // Asleep, it wakes for a note or MIDI event, a param change (the
            // events just queued), a flush the plugin asked for, its own
            // `request_process` or a transport change; else it stays silent.
            let woken = wake_requested
                || self.readouts.keep_awake()
                || !self.pending.is_empty()
                || !self.pending_events.is_empty()
                || self.core.host_data.flush_forced.load(Ordering::Acquire);
            if !woken {
                self.steady_time += frame_count as i64;
                // Nothing was pending, so everything requested is delivered.
                self.core.param_delivery.acknowledge(flush_request);
                return;
            }
            if !self.sleep.wake(&self.core, &self.readouts) {
                // It refused to start: silent, as when stopped.
                self.pending.clear();
                self.params.discard(&mut self.in_flight);
                return;
            }
        }
        // Notes and MIDI are the instrument's input: a block with none is a
        // quiet one for the sleep rules.
        let input_quiet = self.pending.is_empty();
        // A MIDI-dialect port gets raw `CLAP_EVENT_MIDI` bytes instead of
        // `ClapEventNote`.
        if self.pending_choke {
            self.pending_choke = false;
            self.held.clear();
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
            let flags = if event.live { CLAP_EVENT_IS_LIVE } else { 0 };
            match event.kind {
                QueuedKind::Note {
                    key,
                    velocity,
                    channel,
                    on,
                } => {
                    if on {
                        self.held.note_on(channel, key);
                    } else {
                        self.held.note_off(channel, key);
                    }
                    if self.note_dialect == CLAP_NOTE_DIALECT_MIDI {
                        let status = (if on { 0x90 } else { 0x80 }) | channel;
                        self.pending_events.push(ClapEventMidi {
                            header: ClapEventHeader {
                                size: std::mem::size_of::<ClapEventMidi>() as u32,
                                time,
                                space_id: CLAP_CORE_EVENT_SPACE_ID,
                                event_type: CLAP_EVENT_MIDI,
                                flags,
                            },
                            port_index: NOTE_PORT_INDEX as u16,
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
                                flags,
                            },
                            note_id: -1,
                            port_index: NOTE_PORT_INDEX,
                            channel: channel as i16,
                            key: key as i16,
                            velocity: velocity as f64 / 127.0,
                        });
                    }
                }
                QueuedKind::Expression {
                    key,
                    channel,
                    note_id,
                    expression_id,
                    value,
                } => {
                    // A MIDI-dialect port has no note expressions.
                    if self.note_dialect != CLAP_NOTE_DIALECT_MIDI {
                        self.pending_events.push(ClapEventNoteExpression {
                            header: ClapEventHeader {
                                size: std::mem::size_of::<ClapEventNoteExpression>() as u32,
                                time,
                                space_id: CLAP_CORE_EVENT_SPACE_ID,
                                event_type: CLAP_EVENT_NOTE_EXPRESSION,
                                flags,
                            },
                            expression_id,
                            note_id,
                            port_index: NOTE_PORT_INDEX,
                            channel: channel as i16,
                            key: key as i16,
                            value,
                        });
                    }
                }
                QueuedKind::Midi(data) => {
                    self.held.follow_midi(data);
                    self.pending_events.push(ClapEventMidi {
                        header: ClapEventHeader {
                            size: std::mem::size_of::<ClapEventMidi>() as u32,
                            time,
                            space_id: CLAP_CORE_EVENT_SPACE_ID,
                            event_type: CLAP_EVENT_MIDI,
                            flags,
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

        let transport_event = transport_event(transport);

        // Deliberate for now (Bram 2026-10-18, no such plugins in use): an
        // instrument's extra audio outputs (multi-out drum plugins) are not mixed
        // and its event output is switched off; both would need routing for extra
        // outputs and MIDI between plugins.
        let process = ClapProcess {
            steady_time: self.steady_time,
            frames_count: frame_count as u32,
            transport: &transport_event as *const ClapEventTransport as *const c_void,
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
        let ports = &self.ports;
        self.sleep.after_block(
            &self.core,
            &self.readouts,
            status,
            frame_count,
            sample_rate,
            self.held.any(),
            Some(params_idle),
            || input_quiet,
            || {
                ports
                    .main_out()
                    .iter()
                    .all(|ch| crate::plugin_sleep::is_quiet(&ch[..frame_count]))
            },
        );

        let out_bufs = self.ports.main_out();
        let n_out = out_bufs.len();
        if n_out == 0 {
            return;
        }
        #[allow(clippy::needless_range_loop)] // `frame` also places the interleaved sample
        for frame in 0..frame_count {
            let base = frame * out_channels;
            if n_out >= 2 {
                let l = out_bufs[0][frame];
                let r = out_bufs[1][frame];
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
                let m = out_bufs[0][frame] * (gain_l + gain_r) * 0.5;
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
        // `[audio-thread & active]`: not while stopped.
        // Asleep, the plugin's reset waits for its wake (`AudioSleep::reset`).
        if self.may_call_plugin() {
            self.sleep.reset(&self.core);
        }
        self.pending.clear();
        self.held.clear();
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
        let core = load_and_activate(
            &info.path,
            &info.plugin_id,
            &info.name,
            sample_rate,
            max_block,
        )?;
        Ok(instrument_from_core(core, max_block))
    }
}

/// The instrument around an activated `core`: params, note dialect, ports,
/// both halves.
pub(super) unsafe fn instrument_from_core(
    mut core: ClapPluginCore,
    max_block: usize,
) -> (Box<dyn crate::instrument::Instrument>, Vec<EffectControl>) {
    let plugin_ptr = core.plugin_ptr;
    let plugin = &*plugin_ptr;

    let (params, controls) = enumerate_params(&mut core);
    let param_names: Vec<String> = controls.iter().map(|c| c.name().to_string()).collect();
    let param_cells: Vec<crate::effects::ParamCell> = controls.iter().map(|c| c.cell()).collect();

    // `clap.note-ports`: which dialect to send notes in.
    let note_dialect = core.note_dialect();
    let readouts = core.host_data.readouts.clone();
    core.default_stereo_output = true;
    let mut ports = core.take_ports();
    // The warm-up's ports came from `clap.audio-ports` alone; without it
    // the instrument has the assumed stereo output.
    if query_ext::<ClapPluginAudioPorts>(plugin, plugin_ptr, CLAP_EXT_AUDIO_PORTS).is_none() {
        ports = core.query_ports();
    }
    let core = Arc::new(core);

    let instrument = ClapInstrument {
        main_thread: Some(Box::new(ClapMainThread::new(core.clone(), params.clone()))),
        core,
        note_dialect,
        last_process_status: AtomicI32::new(CLAP_PROCESS_CONTINUE),
        sleep: AudioSleep::default(),
        ports,
        pending_events: EventList::with_capacity(params.len() * 3 + INSTRUMENT_EVENT_HEADROOM),
        pending: Vec::with_capacity(INSTRUMENT_EVENT_HEADROOM),
        in_flight: params.in_flight(),
        params,
        param_cells,
        param_names,
        pending_choke: false,
        held: Default::default(),
        steady_time: 0,
        max_block,
        readouts,
    };

    (
        Box::new(instrument) as Box<dyn crate::instrument::Instrument>,
        controls,
    )
}
