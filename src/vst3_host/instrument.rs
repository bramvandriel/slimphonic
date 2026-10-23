//! `Vst3Instrument`, the audio half of a hosted VST3 instrument, and
//! `instantiate_instrument`.

use super::*;

/// Loads `info` as an instrument (`load_vst3` with its event input bus)
/// and returns a `Box<dyn Instrument>`.
pub fn instantiate_instrument(
    info: &Vst3PluginInfo,
    sample_rate: u32,
    max_block: usize,
    saved_state: Option<&Vst3SavedState>,
) -> Result<(Box<dyn Instrument>, Vec<EffectControl>), String> {
    // Held for the whole load; see `lock_module_entry`.
    let _vst3_entry_guard = crate::plugin_library::lock_module_entry();
    unsafe {
        let loaded = load_vst3(info, sample_rate, max_block, saved_state, BusKind::Event)?;
        let has_event_in = loaded.has_input;
        let param_cells: Vec<crate::effects::ParamCell> =
            loaded.controls.iter().map(|c| c.cell()).collect();
        // CC and pitch bend: VST3 has no raw-MIDI event, so `finish` asks
        // `IMidiMapping` for the table (`midi_map.rs`).
        let parts = loaded.finish(sample_rate, max_block);
        let instrument = Vst3Instrument::assemble(
            parts.core,
            Some(parts.gui),
            sample_rate,
            max_block,
            has_event_in,
            parts.param_ids,
            parts.params,
            param_cells,
            parts.midi_map,
        );
        Ok((Box::new(instrument) as Box<dyn Instrument>, parts.controls))
    }
}

/// Notes a `Vst3Instrument`'s queues hold per block; past it a note is
/// dropped rather than growing them on the audio thread.
const NOTE_HEADROOM: usize = 512;

/// A CC or pitch bend waiting for the next block, still raw: the table is
/// looked up when the block is built, after a new one is installed.
#[derive(Clone, Copy)]
struct QueuedMidi {
    offset: u32,
    channel: u8,
    /// 0..=127 a CC, `CTRL_NUMBER_PITCH_BEND` pitch bend.
    controller: u8,
    /// Normalized, as the mapped parameter takes it.
    value: f64,
}

/// Pushes `item` if `vec` has room, never growing it (audio thread);
/// `false` when it is full.
fn push_within_capacity<T>(vec: &mut Vec<T>, item: T) -> bool {
    if vec.len() < vec.capacity() {
        vec.push(item);
        true
    } else {
        false
    }
}

// Vst3Instrument: the audio-thread side of one instrument; fields, `Drop`
// and `Send` mirror `Vst3Effect`.

pub struct Vst3Instrument {
    /// See `Vst3Effect::gui`.
    gui: Option<Box<Vst3Gui>>,
    core: Arc<Vst3Core>,
    sample_rate: f64,
    max_block: usize,
    has_event_in: bool,
    /// Memory for every declared bus; the inputs stay silent.
    buses: BusBuffers,
    param_ids: Vec<u32>,
    /// See `Vst3Effect::params`.
    params: ParamMirror,
    in_flight: InFlight,
    /// See `ClapInstrument::param_cells`.
    param_cells: Vec<crate::effects::ParamCell>,
    /// The host's changes (and MIDI points) in, the processor's out.
    lists: ParamLists,
    event_list: Box<EventListObj>,
    /// Notes queued since the last `render`; only reached under the outer
    /// instrument mutex.
    pending_notes: Vec<QueuedNote>,
    /// Currently sounding notes as (channel, pitch), so `reset` can queue a
    /// real note-off for each. VST3 has no choke event, so a release tail
    /// can still ring briefly after `reset`.
    held_notes: Vec<(u8, u8)>,
    /// CCs and pitch bends since the last `render`, in arrival order.
    pending_midi: Vec<QueuedMidi>,
    /// Where each (channel, controller) goes (`midi_map.rs`); a newer one
    /// arrives through `Vst3Core::midi_map`.
    midi_map: Box<MidiMap>,
    /// Notes and MIDI points dropped for want of room (the queues' fixed
    /// capacity), since load.
    dropped_events: u64,
    /// Whether the plugin sleeps, and what wakes it (`sleep.rs`).
    sleep: sleep::AudioSleep,
}

unsafe impl Send for Vst3Instrument {}

impl Vst3Instrument {
    /// The audio half around a loaded `core`; see `Vst3Effect::assemble`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn assemble(
        core: Arc<Vst3Core>,
        gui: Option<Box<Vst3Gui>>,
        sample_rate: u32,
        max_block: usize,
        has_event_in: bool,
        param_ids: Vec<u32>,
        params: ParamMirror,
        param_cells: Vec<crate::effects::ParamCell>,
        midi_map: Box<MidiMap>,
    ) -> Self {
        let core_plan = core.plan();
        Vst3Instrument {
            gui,
            core,
            sample_rate: sample_rate as f64,
            max_block,
            has_event_in,
            buses: BusBuffers::new(&core_plan, max_block),
            // All sized so a block never grows them on the audio thread:
            // every param changed plus the MIDI points; up to
            // `NOTE_HEADROOM` notes queued, delivered and held per block.
            lists: ParamLists::new(&param_ids, MIDI_POINT_CAPACITY),
            param_ids,
            in_flight: params.in_flight(),
            params,
            param_cells,
            event_list: Box::new(EventListObj {
                vtbl: &EVENT_LIST_VTBL,
                notes: Vec::with_capacity(NOTE_HEADROOM),
            }),
            pending_notes: Vec::with_capacity(NOTE_HEADROOM),
            held_notes: Vec::with_capacity(NOTE_HEADROOM),
            pending_midi: Vec::with_capacity(MIDI_POINT_CAPACITY),
            midi_map,
            dropped_events: 0,
            sleep: Default::default(),
        }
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

impl Vst3Instrument {
    /// See `Vst3Effect::flush_pending_params_offline`.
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
            &mut self.event_list,
            &self.param_ids,
            &self.params,
            &mut self.in_flight,
            self.sample_rate,
        );
    }

    /// See `Vst3Effect::may_call_plugin`; a restart also says whether the
    /// event input is on.
    fn may_call_plugin(&mut self) -> bool {
        let buses = &mut self.buses;
        let has_event_in = &mut self.has_event_in;
        let sleep = &mut self.sleep;
        let core = &self.core;
        core.restart.audio_gate(
            || core.stop_processing_here(),
            |handoff| {
                if let Some(new) = handoff.buses.as_mut() {
                    std::mem::swap(buses, new);
                }
                *has_event_in = handoff.has_input;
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

    /// Never lets the plugin sleep: a reference render for the tests.
    #[cfg(test)]
    pub(super) fn forbid_sleep_for_test(&mut self) {
        self.sleep.never = true;
    }

    fn queue_note(&mut self, note: QueuedNote) {
        let note = QueuedNote {
            seq: self.pending_notes.len() as u32,
            channel: note.channel & 0x0F,
            ..note
        };
        if !push_within_capacity(&mut self.pending_notes, note) {
            self.dropped_events += 1;
            return;
        }
        let key = (note.channel, note.note);
        if !note.is_on {
            self.held_notes.retain(|&held| held != key);
        } else if !push_within_capacity(&mut self.held_notes, key) {
            // `reset` won't release this one; the plugin's own release does.
            self.dropped_events += 1;
        }
    }

    /// A CC or pitch bend for the next block (normalized `value`).
    fn queue_midi(&mut self, channel: u8, controller: u8, value: f64, offset: u32) {
        let midi = QueuedMidi {
            offset,
            channel: channel & 0x0F,
            controller,
            value,
        };
        if !push_within_capacity(&mut self.pending_midi, midi) {
            self.dropped_events += 1;
        }
    }

    /// The parameter (index) the current table sends `controller` on
    /// `channel` to.
    #[cfg(test)]
    pub(super) fn midi_target(&self, channel: u8, controller: u8) -> Option<usize> {
        self.midi_map.target(channel, controller)
    }

    /// Notes and MIDI points dropped for want of room since load (the
    /// queues' own, and points past a parameter queue's or the pool's).
    #[cfg(test)]
    pub(super) fn dropped_events(&self) -> u64 {
        self.dropped_events + self.lists.input.overflowed()
    }
}

fn note(offset: u32, channel: u8, note: u8, velocity: u8, is_on: bool, live: bool) -> QueuedNote {
    QueuedNote {
        offset,
        seq: 0,
        channel,
        note,
        velocity,
        is_on,
        live,
    }
}

impl Instrument for Vst3Instrument {
    fn flush_params_offline(&mut self) {
        Vst3Instrument::flush_pending_params_offline(self);
    }

    fn reactivate(&mut self, sample_rate: u32) -> bool {
        self.sample_rate = sample_rate as f64;
        let started = self.core.reactivate(sample_rate, self.max_block);
        self.sleep.clear(self.core.processor_out.readouts());
        started
    }

    fn note_on(&mut self, pitch: u8, velocity: u8) {
        self.note_on_at(pitch, velocity, 0, 0, false);
    }

    fn note_off(&mut self, pitch: u8) {
        self.note_off_at(pitch, 0, 0, 0, false);
    }

    fn note_on_at(&mut self, pitch: u8, velocity: u8, channel: u8, offset: u32, live: bool) {
        self.queue_note(note(offset, channel, pitch, velocity, true, live));
    }

    fn note_off_at(&mut self, pitch: u8, velocity: u8, channel: u8, offset: u32, live: bool) {
        self.queue_note(note(offset, channel, pitch, velocity, false, live));
    }

    fn control_change(&mut self, cc: u8, value: u8) {
        self.control_change_at(cc, value, 0, 0, false);
    }

    fn pitch_bend(&mut self, value_14bit: u16) {
        self.pitch_bend_at(value_14bit, 0, 0, false);
    }

    /// A parameter point on whatever the table maps the CC to (`live`
    /// has nowhere to go: a parameter point carries no flags).
    fn control_change_at(&mut self, cc: u8, value: u8, channel: u8, offset: u32, _live: bool) {
        if cc < 128 {
            self.queue_midi(channel, cc, value.min(127) as f64 / 127.0, offset);
        }
    }

    fn pitch_bend_at(&mut self, value_14bit: u16, channel: u8, offset: u32, _live: bool) {
        let value = value_14bit.min(0x3FFF) as f64 / 0x3FFF as f64;
        self.queue_midi(channel, CTRL_NUMBER_PITCH_BEND as u8, value, offset);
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
        transport: &TransportInfo,
    ) {
        if out_channels == 0 {
            return;
        }
        // Suspended for a restart, or inactive after a refused one: silent,
        // and what was queued for it is dropped rather than piling up.
        let delivery_request = self.core.param_delivery.requested();
        if !self.may_call_plugin() {
            self.core.param_delivery.acknowledge(delivery_request);
            self.pending_notes.clear();
            self.pending_midi.clear();
            self.sleep.clear(self.core.processor_out.readouts());
            return;
        }
        let frame_count = (output.len() / out_channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }
        let last_frame = frame_count as u32 - 1;
        let transport_changed = self
            .sleep
            .transport_changed(Some(crate::plugin_sleep::TransportKey::of(transport)));
        // Notes and MIDI are the instrument's input: a block with none is a
        // quiet one for the sleep rules.
        let input_quiet = self.pending_notes.is_empty() && self.pending_midi.is_empty();

        // A table the main thread re-read; the replaced one goes back to
        // it to be freed.
        if let Some(new) = self.core.midi_map.take() {
            let old = std::mem::replace(&mut self.midi_map, new);
            self.core.midi_map.retire(old);
        }
        // CC and pitch bend ride the parameter queues, at their offsets,
        // after the host's own values.
        let midi_map = &self.midi_map;
        let pending_midi = &mut self.pending_midi;
        push_param_changes_with(
            &mut self.lists.input,
            &self.param_ids,
            &self.params,
            &mut self.in_flight,
            |changes| {
                for midi in pending_midi.drain(..) {
                    if let Some(index) = midi_map.target(midi.channel, midi.controller) {
                        let offset = midi.offset.min(last_frame) as i32;
                        changes.push_point(index, offset, midi.value);
                    }
                }
            },
        );
        if self.sleep.is_asleep() {
            // Asleep, it wakes for a note or MIDI point, a param change (the
            // queues just filled) or a transport change; else it adds
            // nothing.
            if input_quiet
                && !transport_changed
                && self.lists.input.queues.is_empty()
                && !self.core.processor_out.readouts().keep_awake()
            {
                // Nothing was pending, so everything requested is delivered.
                self.core.param_delivery.acknowledge(delivery_request);
                return;
            }
            self.sleep.wake(self.core.processor_out.readouts());
        }

        // Time-ordered, offsets clamped into this block; `seq` keeps the
        // order total so `sort_unstable` (no allocation) is safe.
        for n in self.pending_notes.iter_mut() {
            n.offset = n.offset.min(last_frame);
        }
        self.pending_notes
            .sort_unstable_by_key(|n| (n.offset, n.seq));
        self.event_list.notes.clear();
        self.event_list.notes.append(&mut self.pending_notes);
        if !self.has_event_in {
            // No event bus to send them to; the list still goes, empty
            // (never null, StyleGuideAndTips section 12).
            self.event_list.notes.clear();
        }

        self.buses.begin_block(frame_count);
        let mut ctx = process_context(transport, transport.playhead_samples, self.sample_rate);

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
            input_events: self.event_list.as_mut() as *mut EventListObj as *mut c_void,
            output_events: std::ptr::null_mut(),
            process_context: &mut ctx,
        };

        self.buses.attach(&mut data);
        self.lists.attach(&mut data);

        unsafe { self.core.process(&mut data) };
        self.params.commit(&mut self.in_flight);
        self.core.processor_out.collect(&mut self.lists.output);
        self.core.param_delivery.acknowledge(delivery_request);

        self.buses.finish_block(frame_count);
        let hint = sleep::sleep_hint(
            self.core.tail_samples(),
            false,
            !self.held_notes.is_empty(),
            self.buses.plan().event_out > 0,
        );
        let buses = &self.buses;
        self.sleep.after_block(
            self.core.processor_out.readouts(),
            hint,
            frame_count,
            sample_rate,
            || input_quiet,
            || {
                let (out_l, out_r) = buses.main_out();
                crate::plugin_sleep::is_quiet(&out_l[..frame_count])
                    && crate::plugin_sleep::is_quiet(&out_r[..frame_count])
            },
        );

        let (out_l, out_r) = self.buses.main_out();
        for frame in 0..frame_count {
            let base = frame * out_channels;
            let l = out_l[frame];
            let r = out_r[frame];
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
        }
    }

    fn deliver_pending_params(&mut self) {
        // As `Vst3Effect::deliver_pending_params`.
        self.flush_pending_params();
    }

    fn reset(&mut self) {
        // No note-offs into a plugin that isn't processing; a later
        // activation starts clean anyway.
        if !self.may_call_plugin() {
            self.held_notes.clear();
            self.pending_notes.clear();
            self.pending_midi.clear();
            return;
        }
        // Each one released, in place: a note-off only ever removes from
        // `held_notes`, so walking it from the end sees each once.
        while let Some(&(channel, pitch)) = self.held_notes.last() {
            self.queue_note(note(0, channel, pitch, 0, false, false));
            if self.held_notes.last() == Some(&(channel, pitch)) {
                // The note-off didn't fit; this one stays unreleased.
                self.held_notes.pop();
            }
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
