//! `Vst3Effect`, the audio half of a hosted VST3 effect, and `instantiate`.

use super::*;

/// What an effect slot loads a VST3 plugin as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Vst3EffectRole {
    /// An audio effect: an audio output is required, event output stays off.
    #[default]
    Audio,
    /// A MIDI effect (a slot in a track's MIDI chain): it may have no audio
    /// output (the buffer is then left untouched), and its event output 0 is
    /// switched on, its notes handed back by `Effect::take_notes`.
    #[cfg_attr(not(test), allow(dead_code))] // set by the MIDI chain's load, still to come
    Midi,
}

/// Loads `info` as an audio effect (`load_vst3` with its audio input bus).
pub fn instantiate(
    info: &Vst3PluginInfo,
    sample_rate: u32,
    max_block: usize,
    saved_state: Option<&Vst3SavedState>,
) -> Result<(Box<dyn Effect>, Vec<EffectControl>), String> {
    instantiate_as(
        info,
        sample_rate,
        max_block,
        saved_state,
        Vst3EffectRole::Audio,
    )
}

/// Loads `info` as an effect in `role`.
#[cfg_attr(not(test), allow(dead_code))] // the MIDI chain's load passes `Midi`, still to come
pub fn instantiate_as(
    info: &Vst3PluginInfo,
    sample_rate: u32,
    max_block: usize,
    saved_state: Option<&Vst3SavedState>,
    role: Vst3EffectRole,
) -> Result<(Box<dyn Effect>, Vec<EffectControl>), String> {
    let buses = match role {
        Vst3EffectRole::Audio => BusKind::Audio,
        Vst3EffectRole::Midi => BusKind::MidiEffect,
    };
    // Held for the whole load; see `lock_module_entry`.
    let _vst3_entry_guard = crate::plugin_library::lock_module_entry();
    unsafe {
        let loaded = load_vst3(info, sample_rate, max_block, saved_state, buses)?;
        let parts = loaded.finish(sample_rate, max_block);
        let effect = Vst3Effect::assemble(
            parts.core,
            Some(parts.gui),
            sample_rate,
            max_block,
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
    /// Memory for every declared bus (`bus_layout.rs`), sized at load.
    buses: BusBuffers,
    param_ids: Vec<u32>,
    /// What each param last delivered to the processor; see
    /// `push_param_changes`. `Vst3Gui` shares it to adopt what the
    /// processor reports (`Vst3Gui::adopt_processor_value`).
    params: ParamMirror,
    in_flight: InFlight,
    /// The host's changes in, the processor's out (`ProcessorOutput`).
    lists: ParamLists,
    /// Always empty: an effect is sent no events, but the list is never
    /// null (StyleGuideAndTips section 12; u-he's plugins read it
    /// unchecked).
    no_events: Box<EventListObj>,
    /// The notes `set_notes` was handed for the coming block, in the
    /// instrument's event-list type; sent when the plugin has an event
    /// input, then cleared. Allocated once.
    events: Box<EventListObj>,
    /// A MIDI effect's output event list: the notes the last `process`
    /// collected, for `take_notes`. Preallocated for a MIDI effect only (the
    /// role is fixed at load, so a restart keeps it); handed to the plugin
    /// only while its event output is on.
    notes_out: Box<NoteOutListObj>,
    /// The notes sent and not yet ended: a plugin holding one does not
    /// sleep on a quiet input.
    held: crate::plugin_sleep::HeldNotes,
    /// This block's transport (`set_transport`); sent with every block,
    /// stopped or not.
    ctx: ProcessContext,
    /// The transport facts whose change wakes a sleeping plugin, from the
    /// last `set_transport`.
    transport: Option<crate::plugin_sleep::TransportKey>,
    /// This block's serial (`TransportInfo::block_serial`), for the heard values.
    block_serial: u64,
    /// Whether the plugin sleeps, and what wakes it (`sleep.rs`).
    sleep: sleep::AudioSleep,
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
        param_ids: Vec<u32>,
        params: ParamMirror,
    ) -> Self {
        let buses = BusBuffers::new(&core.plan(), max_block);
        let notes_out = if core.input == BusKind::MidiEffect {
            crate::note_log::NoteList::preallocated()
        } else {
            crate::note_log::NoteList::default()
        };
        Vst3Effect {
            notes_out: Box::new(NoteOutListObj::new(notes_out)),
            gui,
            core,
            sample_rate: sample_rate as f64,
            max_block,
            buses,
            lists: ParamLists::new(&param_ids, 0),
            param_ids,
            in_flight: params.in_flight(),
            params,
            no_events: Box::new(EventListObj {
                vtbl: &EVENT_LIST_VTBL,
                notes: Vec::new(),
            }),
            ctx: ProcessContext {
                sample_rate: sample_rate as f64,
                ..Default::default()
            },
            events: Box::new(EventListObj {
                vtbl: &EVENT_LIST_VTBL,
                notes: Vec::with_capacity(crate::note_input::NOTE_EVENT_ROOM),
            }),
            held: Default::default(),
            transport: None,
            block_serial: 0,
            sleep: Default::default(),
        }
    }

    /// Delivers every pending host-side param change now, for a save with
    /// no stream running. Call only as the audio role (`run_as_audio_role`),
    /// holding this half's lock, so nothing else processes the plugin.
    pub(crate) fn flush_pending_params_offline(&mut self) {
        self.flush_pending_params();
    }

    fn flush_pending_params(&mut self) {
        if !self.may_call_plugin() {
            // Suspended for a restart: nothing reaches the plugin; the values
            // stay pending for the block after it resumes.
            let request = self.core.param_delivery.requested();
            self.core.param_delivery.acknowledge(request);
            return;
        }
        flush_params(
            &self.core,
            &mut self.lists,
            &mut self.no_events,
            &self.param_ids,
            &self.params,
            &mut self.in_flight,
            self.sample_rate,
        );
    }

    /// Whether this half may call into the plugin now: the restart
    /// handshake's gate (which stops processing here for a suspend, and
    /// installs a finished restart's buses, `plugin_restart::
    /// RestartHandshake::audio_gate`), then the lifecycle. First thing on
    /// every path into the plugin.
    fn may_call_plugin(&mut self) -> bool {
        let buses = &mut self.buses;
        let sleep = &mut self.sleep;
        let core = &self.core;
        core.restart.audio_gate(
            || core.stop_processing_here(),
            |handoff| {
                if let Some(new) = handoff.buses.as_mut() {
                    std::mem::swap(buses, new);
                }
                // The restart read the tail again; the count starts over.
                sleep.clear(core.processor_out.readouts());
            },
        ) && core.may_call_plugin()
    }

    /// Whether the plugin sleeps now.
    #[cfg(test)]
    pub(super) fn is_asleep_for_test(&self) -> bool {
        self.sleep.is_asleep()
    }

    /// Whether the plugin has a sidechain input the slot's source feeds.
    pub fn has_sidechain_port(&self) -> bool {
        self.buses.plan().sidechain > 0
    }

    /// Whether the plugin has an active event input, which a routed
    /// track's notes can be sent to.
    pub fn has_event_in(&self) -> bool {
        self.buses.plan().event_in_on
    }

    /// Whether the plugin's event output is on (a MIDI effect that declares
    /// one), whose notes `take_notes` hands back.
    #[cfg_attr(not(test), allow(dead_code))] // read by the MIDI chain stage, still to come
    pub fn has_note_output(&self) -> bool {
        self.buses.plan().event_out_on
    }

    pub(crate) fn take_gui_state(&mut self) -> Option<Box<Vst3Gui>> {
        self.gui.take()
    }

    /// Whether the bring-up refused the saved state it was given (`load`
    /// notes it on the readouts), taken once; asked before `take_gui_state`.
    pub(crate) fn take_saved_state_refused(&self) -> bool {
        self.gui
            .as_ref()
            .is_some_and(|gui| gui.readouts().take_saved_state_refused())
    }
}

impl Effect for Vst3Effect {
    fn flush_params_offline(&mut self) {
        Vst3Effect::flush_pending_params_offline(self);
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn reactivate(&mut self, sample_rate: u32) -> bool {
        self.sample_rate = sample_rate as f64;
        let started = self.core.reactivate(sample_rate, self.max_block);
        self.sleep.clear(self.core.processor_out.readouts());
        started
    }

    fn set_transport(&mut self, transport: &TransportInfo, playhead_samples: u64) {
        self.ctx = process_context(transport, playhead_samples, self.sample_rate);
        self.transport = Some(crate::plugin_sleep::TransportKey::of(transport));
        self.block_serial = transport.block_serial;
    }

    /// Notes only: a VST3 effect has no controller map for CCs, pitch
    /// bend or note expressions (the instrument's table is for its own
    /// GUI-learnt mapping), so those are not sent.
    fn set_notes(&mut self, notes: &[crate::note_log::TapEvent]) {
        self.events.notes.clear();
        if !self.buses.plan().event_in_on {
            return;
        }
        for (seq, event) in notes.iter().enumerate() {
            let Some(note) = QueuedNote::from_tap(event, seq as u32) else {
                continue;
            };
            if self.events.notes.len() == self.events.notes.capacity() {
                break;
            }
            if note.is_on {
                self.held.note_on(note.channel, note.note);
            } else {
                self.held.note_off(note.channel, note.note);
            }
            self.events.notes.push(note);
        }
    }

    fn take_notes(&mut self, out: &mut crate::note_log::NoteList) {
        out.append_from(&mut self.notes_out.notes);
    }

    fn deliver_pending_params(&mut self) {
        // Not processed this block (bypassed): a zero-sample flush carries
        // the pending values; an inactive plugin is not called at all.
        self.flush_pending_params();
    }

    fn reset(&mut self) {
        if self.may_call_plugin() {
            self.core.cycle_processing_here();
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
        self.notes_out.notes.clear();
        if channels == 0 {
            return;
        }
        // Suspended for a restart, or inactive after a refused one: the
        // input passes dry and nothing is queued, delivered or committed.
        let delivery_request = self.core.param_delivery.requested();
        if !self.may_call_plugin() {
            self.core.param_delivery.acknowledge(delivery_request);
            self.sleep.clear(self.core.processor_out.readouts());
            self.events.notes.clear();
            self.held.clear();
            return;
        }
        let frame_count = (buffer.len() / channels).min(self.max_block);
        if frame_count == 0 {
            self.events.notes.clear();
            return;
        }
        let last_frame = frame_count as u32 - 1;
        for n in self.events.notes.iter_mut() {
            n.offset = n.offset.min(last_frame);
        }
        let had_notes = !self.events.notes.is_empty();
        let samples = frame_count * channels;
        let transport_changed = self.sleep.transport_changed(self.transport);

        // Block-granular parameter diffing (see the module doc).
        push_param_changes(
            &mut self.lists.input,
            &self.param_ids,
            &self.params,
            self.block_serial,
            &mut self.in_flight,
        );
        if self.sleep.is_asleep() {
            // Asleep, it wakes for input above the quiet line, a param
            // change (the queues just filled) or a transport change; else
            // it outputs silence, as it would for its quiet input.
            let woken = transport_changed
                || self.core.processor_out.readouts().keep_awake()
                || !self.lists.input.queues.is_empty()
                || had_notes
                || !effect_input_quiet(&buffer[..samples], sidechain);
            if !woken {
                buffer[..samples].fill(0.0);
                // Nothing was pending, so everything requested is delivered.
                self.core.param_delivery.acknowledge(delivery_request);
                return;
            }
            self.sleep.wake(self.core.processor_out.readouts());
        }

        self.buses.begin_block(frame_count);
        self.buses.feed_main(buffer, channels, frame_count);
        self.buses.feed_sidechain(sidechain, channels, frame_count);

        self.ctx.sample_rate = self.sample_rate;
        // Output events only from a MIDI effect: an instrument's or audio
        // effect's event output is off, and its list stays null as before.
        let output_events = if self.buses.plan().event_out_on {
            self.notes_out.last_frame = last_frame;
            self.notes_out.as_ptr()
        } else {
            std::ptr::null_mut()
        };

        let mut data = ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: frame_count as i32,
            num_inputs: 0,
            num_outputs: 0,
            inputs: std::ptr::null_mut(),
            outputs: std::ptr::null_mut(),
            input_parameter_changes: std::ptr::null_mut(),
            output_parameter_changes: std::ptr::null_mut(),
            input_events: self.events.as_mut() as *mut EventListObj as *mut c_void,
            output_events,
            process_context: &mut self.ctx,
        };

        self.buses.attach(&mut data);
        self.lists.attach(&mut data);

        unsafe { self.core.process(&mut data) };
        self.params.commit(&mut self.in_flight);
        self.core.processor_out.collect(&mut self.lists.output);
        self.core.param_delivery.acknowledge(delivery_request);
        self.events.notes.clear();

        self.buses.finish_block(frame_count);
        // `buffer` still holds the input here; the output goes in below.
        let hint = sleep::sleep_hint(
            self.core.tail_samples(),
            true,
            self.held.any(),
            self.buses.plan().event_out > 0,
        );
        let buses = &self.buses;
        self.sleep.after_block(
            self.core.processor_out.readouts(),
            hint,
            frame_count,
            sample_rate,
            || !had_notes && effect_input_quiet(&buffer[..samples], sidechain),
            || {
                buses
                    .main_out()
                    .iter()
                    .all(|ch| crate::plugin_sleep::is_quiet(&ch[..frame_count]))
            },
        );

        // A MIDI effect without an audio output leaves the buffer as it was.
        if self.buses.plan().main_out == 0 {
            return;
        }
        crate::plugin_channels::port_to_stream(
            self.buses.main_out(),
            buffer,
            channels,
            frame_count,
        );
    }
}

/// An effect's input for the sleep rules: the main input and the
/// sidechain both quiet.
fn effect_input_quiet(input: &[f32], sidechain: Option<&[f32]>) -> bool {
    crate::plugin_sleep::is_quiet(input) && sidechain.is_none_or(crate::plugin_sleep::is_quiet)
}
