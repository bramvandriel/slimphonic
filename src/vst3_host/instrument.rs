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
    // Held for the whole load; see `VST3_ENTRY_LOCK`.
    let _vst3_entry_guard = VST3_ENTRY_LOCK.lock_ignore_poison();
    unsafe {
        let loaded = load_vst3(info, sample_rate, max_block, saved_state, BusKind::Event)?;
        let has_event_in = loaded.has_input;
        let param_cells: Vec<crate::effects::ParamCell> =
            loaded.controls.iter().map(|c| c.cell()).collect();

        // Pitch bend: VST3 has no raw-MIDI event, so ask `IMidiMapping`
        // which `ParamID` (if any) is driven by `kPitchBend`. `None` makes
        // `pitch_bend` a no-op.
        let mut pitch_bend_param_id: Option<u32> = None;
        if let Some(controller_obj) = loaded.controller {
            if let Some(midi_mapping) = qi(controller_obj, &IID_IMIDI_MAPPING) {
                let midi_mapping_vtbl = &*(*(midi_mapping as *const *const IMidiMappingVtbl));
                let mut id: u32 = 0;
                if (midi_mapping_vtbl.get_midi_controller_assignment)(
                    midi_mapping,
                    0,
                    0,
                    CTRL_NUMBER_PITCH_BEND,
                    &mut id,
                ) == K_RESULT_TRUE
                {
                    pitch_bend_param_id = Some(id);
                }
                release(midi_mapping);
            }
        }

        let parts = loaded.finish(sample_rate, max_block, false);
        let instrument = Vst3Instrument::assemble(
            parts.core,
            Some(parts.gui),
            sample_rate,
            max_block,
            has_event_in,
            parts.param_ids,
            parts.params,
            param_cells,
            pitch_bend_param_id,
        );
        Ok((Box::new(instrument) as Box<dyn Instrument>, parts.controls))
    }
}

/// Notes a `Vst3Instrument`'s queues hold per block before growing (once).
const NOTE_HEADROOM: usize = 512;

// Vst3Instrument: the audio-thread side of one instrument; fields, `Drop`
// and `Send` mirror `Vst3Effect`.

pub struct Vst3Instrument {
    /// See `Vst3Effect::gui`.
    gui: Option<Box<Vst3Gui>>,
    core: Arc<Vst3Core>,
    sample_rate: f64,
    max_block: usize,
    has_event_in: bool,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    /// Both channels of the silent input bus `render` points `inputs` at.
    silent_in: Vec<f32>,
    param_ids: Vec<u32>,
    /// See `Vst3Effect::params`.
    params: ParamMirror,
    in_flight: InFlight,
    /// See `ClapInstrument::param_cells`.
    param_cells: Vec<crate::effects::ParamCell>,
    param_changes: Box<ParamChangesObj>,
    event_list: Box<EventListObj>,
    /// Notes queued since the last `render`; only reached under the outer
    /// instrument mutex.
    pending_notes: Vec<QueuedNote>,
    /// Currently sounding notes, so `reset` can queue a real note-off for
    /// each. VST3 has no choke event, so a release tail can still ring
    /// briefly after `reset`.
    held_notes: Vec<u8>,
    /// The `ParamID` `IMidiMapping` named for `kPitchBend`, if any.
    pitch_bend_param_id: Option<u32>,
    /// The latest pitch-bend value (normalized, 0.5 = center) since the
    /// last `render`; last write in a block wins.
    pending_pitch_bend: Option<f64>,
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
        pitch_bend_param_id: Option<u32>,
    ) -> Self {
        let param_count = param_ids.len();
        Vst3Instrument {
            gui,
            core,
            sample_rate: sample_rate as f64,
            max_block,
            has_event_in,
            out_l: vec![0.0; max_block],
            out_r: vec![0.0; max_block],
            silent_in: vec![0.0; max_block],
            param_ids,
            in_flight: params.in_flight(),
            params,
            param_cells,
            // All sized so a block never grows them on the audio thread:
            // every param changed plus pitch bend; up to `NOTE_HEADROOM`
            // notes queued, delivered and held per block.
            param_changes: Box::new(ParamChangesObj {
                vtbl: &PARAM_CHANGES_VTBL,
                queues: Vec::with_capacity(param_count + 1),
            }),
            event_list: Box::new(EventListObj {
                vtbl: &EVENT_LIST_VTBL,
                notes: Vec::with_capacity(NOTE_HEADROOM),
            }),
            pending_notes: Vec::with_capacity(NOTE_HEADROOM),
            held_notes: Vec::with_capacity(NOTE_HEADROOM),
            pitch_bend_param_id,
            pending_pitch_bend: None,
        }
    }

    pub(crate) fn take_gui_state(&mut self) -> Option<Box<Vst3Gui>> {
        self.gui.take()
    }
}

impl Vst3Instrument {
    /// See `Vst3Effect::flush_pending_params_offline`.
    pub(crate) fn flush_pending_params_offline(&mut self) {
        self.flush_pending_params();
    }

    fn flush_pending_params(&mut self) {
        flush_params(
            &self.core,
            &mut self.param_changes,
            &mut self.event_list,
            &self.param_ids,
            &self.params,
            &mut self.in_flight,
            self.sample_rate,
        );
    }

    fn queue_note(&mut self, offset: u32, note: u8, velocity: u8, is_on: bool) {
        let seq = self.pending_notes.len() as u32;
        self.pending_notes.push(QueuedNote {
            offset,
            seq,
            note,
            velocity,
            is_on,
        });
        if is_on {
            self.held_notes.push(note);
        } else {
            self.held_notes.retain(|&n| n != note);
        }
    }
}

impl Instrument for Vst3Instrument {
    fn reactivate(&mut self, sample_rate: u32) -> bool {
        self.sample_rate = sample_rate as f64;
        self.core.reactivate(sample_rate, self.max_block)
    }

    fn note_on(&mut self, note: u8, velocity: u8) {
        self.queue_note(0, note, velocity, true);
    }

    fn note_off(&mut self, note: u8) {
        self.queue_note(0, note, 0, false);
    }

    fn note_on_at(
        &mut self,
        note: u8,
        velocity: u8,
        _channel: u8,
        offset_frames: u32,
        _live: bool,
    ) {
        self.queue_note(offset_frames, note, velocity, true);
    }

    fn note_off_at(
        &mut self,
        note: u8,
        _velocity: u8,
        _channel: u8,
        offset_frames: u32,
        _live: bool,
    ) {
        self.queue_note(offset_frames, note, 0, false);
    }

    fn pitch_bend(&mut self, value_14bit: u16) {
        if self.pitch_bend_param_id.is_some() {
            self.pending_pitch_bend = Some(value_14bit.min(0x3FFF) as f64 / 0x3FFF as f64);
        }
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
        transport: &TransportInfo,
    ) {
        if out_channels == 0 {
            return;
        }
        // Inactive after a refused reactivation: silent, and what was
        // queued for it is dropped rather than piling up.
        let delivery_request = self.core.param_delivery.requested();
        if !self.core.may_call_plugin() {
            self.core.param_delivery.acknowledge(delivery_request);
            self.pending_notes.clear();
            self.pending_pitch_bend = None;
            return;
        }
        let frame_count = (output.len() / out_channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }

        push_param_changes(
            &mut self.param_changes,
            &self.param_ids,
            &self.params,
            &mut self.in_flight,
        );
        // Pitch bend rides the same parameter queue on the mapped `ParamID`.
        if let (Some(id), Some(value)) = (self.pitch_bend_param_id, self.pending_pitch_bend.take())
        {
            self.param_changes.queues.push(ParamValueQueueObj {
                vtbl: &PARAM_VALUE_QUEUE_VTBL,
                param_id: id,
                value,
            });
        }

        // Time-ordered, offsets clamped into this block; `seq` keeps the
        // order total so `sort_unstable` (no allocation) is safe.
        let last_frame = frame_count as u32 - 1;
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

        let mut out_ptrs = [self.out_l.as_mut_ptr(), self.out_r.as_mut_ptr()];
        let mut out_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers32: out_ptrs.as_mut_ptr(),
        };
        // Re-zeroed every block in case a plugin writes to its input.
        self.silent_in[..frame_count].fill(0.0);
        let mut in_ptrs = [self.silent_in.as_mut_ptr(); 2];
        let mut in_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 3,
            channel_buffers32: in_ptrs.as_mut_ptr(),
        };
        let mut ctx = process_context(transport, transport.playhead_samples, self.sample_rate);

        let mut data = ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: frame_count as i32,
            num_inputs: 0,
            num_outputs: 1,
            // Never null, even with no input bus counted: u-he's plugins read `inputs[0]`
            // whatever `num_inputs` says.
            inputs: &mut in_bus,
            outputs: &mut out_bus,
            input_parameter_changes: self.param_changes.as_mut() as *mut ParamChangesObj
                as *mut c_void,
            output_parameter_changes: std::ptr::null_mut(),
            input_events: self.event_list.as_mut() as *mut EventListObj as *mut c_void,
            output_events: std::ptr::null_mut(),
            process_context: &mut ctx,
        };

        unsafe { self.core.process(&mut data) };
        self.params.commit(&mut self.in_flight);
        self.core.param_delivery.acknowledge(delivery_request);

        for frame in 0..frame_count {
            let base = frame * out_channels;
            let l = self.out_l[frame];
            let r = self.out_r[frame];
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

    fn deliver_requested_params(&mut self) {
        // As `Vst3Effect::deliver_requested_params`.
        self.flush_pending_params();
    }

    fn reset(&mut self) {
        // No note-offs into a plugin that isn't processing; a later
        // activation starts clean anyway.
        if !self.core.may_call_plugin() {
            self.held_notes.clear();
            self.pending_notes.clear();
            return;
        }
        // `held_notes` is rebuilt by `queue_note` itself, so it's taken
        // (no new allocation) and reused as the loop source.
        let mut held = std::mem::take(&mut self.held_notes);
        for &note in held.iter() {
            self.queue_note(0, note, 0, false);
        }
        held.clear();
        if self.held_notes.capacity() < held.capacity() {
            self.held_notes = held;
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
