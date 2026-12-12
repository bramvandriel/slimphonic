//! `ClapEffect`, the audio half of a hosted CLAP effect, and `instantiate`.

use super::note_events::push_tap_events;
use super::*;
use crate::note_input::NOTE_EVENT_ROOM;
use crate::note_log::{NoteList, TapEvent};
use crate::plugin_sleep::HeldNotes;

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
    /// The first note input port's dialect, and whether the plugin has a
    /// note input at all; a restart brings the new answers.
    note_dialect: u32,
    has_note_port: bool,
    /// The notes `set_notes` was handed for the coming block; sent with it
    /// and cleared. Allocated once.
    notes: Vec<TapEvent>,
    /// Whether the plugin declares a note output port (re-read on restart),
    /// and the notes the last `process` collected from it, for `take_notes`.
    /// Allocated once when it has one.
    has_note_output: bool,
    notes_out: NoteList,
    /// The notes sent and not yet ended: a plugin holding one does not
    /// sleep on a quiet input (`AudioSleep::after_block`).
    held: HeldNotes,
    /// Transport state set by `Effect::set_transport` each block and
    /// forwarded as the CLAP transport event.
    transport: Option<(crate::instrument::TransportInfo, u64)>,
    /// Whether the plugin sleeps, and what wakes it (`sleep.rs`).
    sleep: AudioSleep,
    /// Meter values polled after every `process()` for the GUI
    /// to read without this instance's mutex — see `plugin_readouts`.
    pub(super) readouts: Arc<crate::plugin_readouts::PluginReadouts>,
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

    fn set_notes(&mut self, notes: &[TapEvent]) {
        // Never grows: the slot hands over at most `NOTE_EVENT_ROOM`.
        let room = NOTE_EVENT_ROOM - self.notes.len();
        self.notes
            .extend_from_slice(&notes[..notes.len().min(room)]);
    }

    fn take_notes(&mut self, out: &mut NoteList) {
        out.append_from(&mut self.notes_out);
    }

    /// The plugin declares a note output port.
    fn has_note_output(&self) -> bool {
        self.has_note_output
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
        let started = self
            .core
            .reactivate(sample_rate, self.max_block, &mut self.ports);
        self.sleep.clear(&self.readouts);
        started
    }

    fn reset(&mut self) {
        // `[audio-thread & active]`: from the chain's panic pass on the
        // audio thread, and only while processing; asleep, at its wake
        // (`AudioSleep::reset`).
        if self.may_call_plugin() {
            self.sleep.reset(&self.core);
        }
        self.held.clear();
    }

    fn process(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32) {
        self.process_with_sidechain(buffer, None, channels, sample_rate);
    }

    fn process_with_sidechain(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        channels: usize,
        sample_rate: u32,
    ) {
        // Only this call's notes are handed back.
        self.notes_out.clear();
        // Not processing (stopped for a restart, or refused one): the
        // buffer passes through dry.
        if channels == 0 {
            return;
        }
        if !self.may_call_plugin() {
            self.sleep.clear(&self.readouts);
            self.notes.clear();
            self.held.clear();
            return;
        }
        let frame_count = (buffer.len() / channels).min(self.max_block);
        if frame_count == 0 {
            self.notes.clear();
            return;
        }
        let samples = frame_count * channels;
        let wake_requested = self.sleep.wake_requested(
            &self.core,
            self.transport
                .as_ref()
                .map(|(t, _)| crate::plugin_sleep::TransportKey::of(t)),
        );
        // Read before the atomics, so a save's request covers every host
        // change made before it (see `ClapMainThread::await_param_delivery`).
        let flush_request = self.core.param_delivery.requested();
        self.pending_events.clear();
        push_param_changes(
            &mut self.pending_events,
            &self.core.param_ids,
            &self.core.param_cookies,
            &self.params,
            self.transport.map_or(0, |(t, _)| t.block_serial),
            &mut self.in_flight,
        );
        // Notes from another track go out with the params, before the
        // sleep decision: a note wakes a sleeping plugin like a param does.
        let had_notes = !self.notes.is_empty();
        if self.has_note_port {
            push_tap_events(
                &mut self.pending_events,
                &self.notes,
                self.note_dialect,
                frame_count as u32 - 1,
                &mut self.held,
            );
        }
        self.notes.clear();
        if self.core.is_asleep() {
            // Asleep, it wakes for input above the quiet line, a param
            // change or a note (the events just queued), a flush the
            // plugin asked for, its own `request_process` or a transport
            // change; else it outputs silence, as it would for its quiet
            // input.
            let woken = wake_requested
                || self.readouts.keep_awake()
                || !self.pending_events.is_empty()
                || self.core.host_data.flush_forced.load(Ordering::Acquire)
                || !effect_input_quiet(&buffer[..samples], sidechain);
            if !woken {
                if !self.ports.main_out().is_empty() {
                    buffer[..samples].fill(0.0);
                }
                self.steady_time += frame_count as i64;
                // Nothing was pending, so everything requested is delivered.
                self.core.param_delivery.acknowledge(flush_request);
                return;
            }
            if !self.sleep.wake(&self.core, &self.readouts) {
                // It refused to start: dry, as when stopped.
                self.params.discard(&mut self.in_flight);
                return;
            }
        }

        crate::plugin_channels::stream_to_port(buffer, channels, self.ports.main_in(), frame_count);
        // The sidechain is another track's block, `channels` wide like the main one;
        // unconnected, its port is silent.
        if let Some(port) = self.ports.sidechain_in() {
            match sidechain {
                Some(sc) => crate::plugin_channels::stream_to_port(sc, channels, port, frame_count),
                None => port.iter_mut().for_each(|ch| ch[..frame_count].fill(0.0)),
            }
        }

        let in_events = ClapInputEvents {
            ctx: &mut self.pending_events as *mut EventList as *mut c_void,
            size: events_size,
            get: events_get,
        };
        // Notes are collected only from a plugin that declares a note output, so an audio
        // effect that happens to send some is not read as a MIDI effect.
        let out_notes = self.has_note_output.then_some(&mut self.notes_out);
        let out_context = OutputContext::new(&self.readouts, out_notes);
        let out_events = out_context.events();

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
        // `buffer` still holds the input here; the output goes in below.
        let ports = &self.ports;
        self.sleep.after_block(
            &self.core,
            &self.readouts,
            status,
            frame_count,
            sample_rate,
            self.held.any(),
            None,
            || !had_notes && effect_input_quiet(&buffer[..samples], sidechain),
            || {
                ports
                    .main_out()
                    .iter()
                    .all(|ch| crate::plugin_sleep::is_quiet(&ch[..frame_count]))
            },
        );

        // No audio output port leaves the buffer untouched.
        crate::plugin_channels::port_to_stream(
            self.ports.main_out(),
            buffer,
            channels,
            frame_count,
        );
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
        let note_dialect = &mut self.note_dialect;
        let has_note_port = &mut self.has_note_port;
        let has_note_output = &mut self.has_note_output;
        let notes_out = &mut self.notes_out;
        let pending_events = &mut self.pending_events;
        let sleep = &mut self.sleep;
        let readouts = &self.readouts;
        let core = &self.core;
        core.restart.audio_gate(
            || core.stop_processing_here(),
            |handoff| {
                std::mem::swap(ports, &mut handoff.ports);
                *note_dialect = handoff.note_dialect;
                *has_note_port = handoff.has_note_port;
                *has_note_output = handoff.has_note_output;
                // As the event list: the old one goes back to be freed on the GUI thread.
                if let Some(list) = handoff.notes_out.as_mut() {
                    std::mem::swap(notes_out, list);
                }
                // Sized on the GUI thread for the port the restart may have
                // turned on; the old list goes back to be freed there.
                if let Some(events) = handoff.events.as_mut() {
                    std::mem::swap(pending_events, events);
                }
                // The restart left the plugin awake.
                sleep.clear(readouts);
            },
        ) && core.is_processing()
    }

    /// Never lets the plugin sleep: a reference render for the tests.
    #[cfg(test)]
    pub(super) fn forbid_sleep_for_test(&mut self) {
        self.sleep.never = true;
    }

    /// Whether the plugin sleeps now.
    #[cfg(test)]
    pub(super) fn is_asleep_for_test(&self) -> bool {
        self.core.is_asleep()
    }

    /// Whether the plugin declared a second (sidechain) input port.
    pub fn has_sidechain_port(&self) -> bool {
        self.ports.has_sidechain()
    }

    /// Whether the plugin declares a note input port, so a track's notes
    /// can be routed to it.
    pub fn has_note_port(&self) -> bool {
        self.has_note_port
    }

    pub fn context_menu_supported(&self) -> bool {
        self.core.context_menu_ext.is_some()
    }

    pub fn loads_files(&self) -> bool {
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

    /// The GUI's lock-free view of this instance's meter values.
    pub fn readouts(&self) -> Arc<crate::plugin_readouts::PluginReadouts> {
        self.readouts.clone()
    }

    /// Stands in for the plugin calling `host.request_callback`.
    #[cfg(test)]
    pub fn simulate_callback_request(&self) {
        unsafe { host_request_callback(&*self.core._host) }
    }

    /// Runs the restart the plugin asked for (Zuiver's Mode change) now, as the GUI's per-frame
    /// pass would: process one block first so the changed parameters reach the plugin.
    #[cfg(test)]
    pub fn run_restart_for_test(&mut self) {
        let with_audio_lock = |f: &mut dyn FnMut()| {
            f();
            true
        };
        let ctx = crate::plugin_gui::RestartContext {
            heartbeat: None,
            with_audio_lock: &with_audio_lock,
        };
        let main = self
            .main_thread_mut()
            .expect("the main-thread half is here");
        let report = crate::plugin_gui::NativeGui::service_restart(main, &ctx);
        assert!(
            matches!(
                report,
                Some(crate::plugin_gui::RestartReport::Restarted { .. })
            ),
            "{report:?}"
        );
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

    /// Polls this plugin's own meter extensions (cheap plugin-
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
            let level = meter.input_level_db;
            self.readouts
                .set_input_level_db((ok && level != f32::NEG_INFINITY).then_some(level));
            self.readouts
                .set_makeup_db((ok && meter.makeup_db != 0.0).then_some(meter.makeup_db));
        }
        if let Some(ext) = self.core.zuiver_readouts_ext {
            let mut r = ClapZuiverReadouts::for_get();
            let ok = unsafe { ((*ext).get)(plugin_ptr, &mut r) };
            self.readouts
                .set_zuiver(ok.then_some(crate::plugin_readouts::ZuiverReadout {
                    voiced: r.voiced != 0,
                    heard_hz: r.heard_hz,
                    output_hz: r.output_hz,
                    held: r.held,
                    latched: r.latched,
                    lingering: r.lingering,
                }));
        }
        if let Some(ext) = self.core.sweep_ext {
            let swept = unsafe { ((*ext).get)(plugin_ptr) };
            self.readouts.set_sweep(Some(swept));
        }
        if let Some(ext) = self.core.envelope_phase_ext {
            let mut reading = ClapEnvelopePhase::default();
            let ok = unsafe { ((*ext).get)(plugin_ptr, &mut reading) };
            self.readouts
                .set_envelope_phase(ok.then_some((reading.phase, reading.cycle_samples)));
        }
    }
}

/// An effect's input for the sleep rules: the main input and the
/// sidechain, quiet only when both are.
fn effect_input_quiet(input: &[f32], sidechain: Option<&[f32]>) -> bool {
    crate::plugin_sleep::is_quiet(input) && sidechain.is_none_or(crate::plugin_sleep::is_quiet)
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
    let note_dialect = core.note_dialect();
    let has_note_port = core.has_note_input();
    let has_note_output = core.has_note_output();
    let core = Arc::new(core);
    let effect = ClapEffect {
        main_thread: Some(Box::new(ClapMainThread::new(core.clone(), params.clone()))),
        core,
        ports,
        pending_events: effect_event_list(params.len(), has_note_port),
        notes: Vec::with_capacity(NOTE_EVENT_ROOM),
        has_note_output,
        notes_out: if has_note_output {
            NoteList::preallocated()
        } else {
            NoteList::default()
        },
        held: HeldNotes::default(),
        in_flight: params.in_flight(),
        params,
        steady_time: 0,
        max_block,
        note_dialect,
        has_note_port,
        transport: None,
        sleep: AudioSleep::default(),
        readouts,
    };

    (Box::new(effect) as Box<dyn Effect>, controls)
}
