//! The audio half: one `region_engine` for the whole kit, each pad one of its parts, and the
//! bus over it. A block's events land each on its own frame.

use super::*;
use region_engine::Part;

/// Upper bound on frames per block.
const MAX_BLOCK_FRAMES: usize = 8192;
/// Hits of one pad that sound at once before the oldest fades, unless its regions set a
/// polyphony of their own.
const HIT_LIMIT: u32 = 8;
/// What the kit's level adds to the engine's, whose centre is 3 dB lower.
const CENTRE_GAIN: f32 = std::f32::consts::SQRT_2;

/// What only the audio-thread callbacks touch.
pub(crate) struct AudioState {
    pub(crate) side: AudioSide,
    /// The controllers' values as the kit's file starts them.
    initial: [f32; 128],
    compressor: compressor::Compressor,
    /// The compressor's mix, from the Glue knob.
    pub(crate) glue: OnePoleSmoother,
    transients: transient_core::DrumPunch,
    /// This block's Transients changes, `(frame, value)` in time order, so the bus applies
    /// each on its own frame; fixed capacity, cleared every block (one past it overwrites the
    /// last, so the block still ends on the final value).
    transients_changes: Vec<(u32, f32)>,
    warmth: warmth::Warmth,
    /// The frames the host let the kit sleep: after it, Glue's envelope stands where the
    /// silence would have taken it, not mid-release.
    sleep_gap: SleepGap,
    /// `(frame, key, note id)` of each pad a choke cut this block, for the note-ends; fixed
    /// capacity, drained every block (one past it is not reported).
    choked: Vec<(u32, u8, i32)>,
    /// Leaves the bus out, for a test of the voices alone.
    #[cfg(test)]
    pub(crate) voices_only: bool,
}

/// `AudioState::choked`'s capacity: two chokes of every pad.
const CHOKED_CAPACITY: usize = 2 * MAX_PADS;
/// `AudioState::transients_changes`' capacity: far above what a host sends for one knob in
/// one block.
const TRANSIENTS_CHANGES_CAPACITY: usize = 64;

/// What the pad's parameters make of its part.
fn part_of(params: &PadParams) -> Part {
    let mode = params.mode();
    Part {
        gain: decibel::db_to_gain(params.volume_db.get()) * CENTRE_GAIN,
        pan: params.pan.get(),
        // Whole semitones, from the next hit.
        tune: params.tune_semitones.get().round() * 100.0,
        glide: false,
        envelope: params.envelope_params(),
        run: mode == PadMode::Run,
        choke: params.choke_group.get().round() as u8,
        hit_limit: HIT_LIMIT,
        ..Part::default()
    }
}

impl AudioState {
    pub(crate) fn new(sample_rate: f32) -> Self {
        Self {
            side: AudioSide::default(),
            initial: [0.0; 128],
            compressor: compressor::Compressor::new(sample_rate),
            glue: OnePoleSmoother::new(0.0, GLUE_SMOOTH_MS, sample_rate),
            transients: transient_core::DrumPunch::new(sample_rate),
            transients_changes: Vec::with_capacity(TRANSIENTS_CHANGES_CAPACITY),
            warmth: warmth::Warmth::new(sample_rate),
            sleep_gap: SleepGap::default(),
            choked: Vec::with_capacity(CHOKED_CAPACITY),
            #[cfg(test)]
            voices_only: false,
        }
    }

    /// Main thread; returns the latency.
    pub(crate) fn activate(&mut self, shared: &Shared, sample_rate: f32) -> u32 {
        self.side.set_sample_rate(sample_rate);
        self.compressor = compressor::Compressor::new(sample_rate);
        self.glue = OnePoleSmoother::new(0.0, GLUE_SMOOTH_MS, sample_rate);
        self.glue.rearm();
        self.sleep_gap.forget();
        // Allocates the lookahead ring: activate, never the callback.
        self.transients.set_sample_rate(sample_rate);
        self.warmth.set_sample_rate(sample_rate);
        // Fixed until the next activation; a render-mode change asks the host for one.
        self.warmth.set_oversampled(shared.render.is_offline());
        self.install(shared);
        self.transients.latency_samples() + self.warmth.latency_samples()
    }

    pub(crate) fn reset(&mut self) {
        self.side.reset();
        self.compressor.reset();
        self.glue.rearm();
        self.transients.reset();
        self.warmth.reset();
        self.sleep_gap.forget();
    }

    /// Gives the engine pads `0..count`.
    fn set_parts(&mut self, shared: &Shared, count: usize) {
        if let Some(engine) = &mut self.side.engine {
            for pad in 0..count {
                engine.set_part(pad as u8, part_of(shared.params_of(pad)));
            }
        }
    }

    /// Takes the engine the loader offers, once the old one is silent.
    fn install(&mut self, shared: &Shared) {
        let Some(swap) = self.side.swap_in(&shared.loader) else {
            return;
        };
        self.initial = swap.controls;
        self.set_parts(shared, MAX_PADS);
        self.side.adopt(&shared.loader, swap);
    }

    /// Cuts the pads `note` addresses.
    fn choke(&mut self, shared: &Shared, time: u32, note: NoteMatch) {
        let keys = note.key.map_or(0..128, |k| k..k.saturating_add(1));
        let Some(engine) = &mut self.side.engine else {
            return;
        };
        for key in keys {
            let pad = shared.pad_for_key(key);
            if pad.is_some_and(|pad| engine.cut_part(pad))
                && self.choked.len() < self.choked.capacity()
            {
                self.choked.push((time, key, note.note_id.unwrap_or(-1)));
            }
        }
    }

    fn note(&mut self, shared: &Shared, time: u32, event: NoteEvent) {
        match event {
            NoteEvent::Choke(note) => self.choke(shared, time, note),
            event => {
                // A hit silences its choke group, whether or not it sounds.
                if let NoteEvent::On { key, velocity, .. } = event {
                    let pad = shared.pad_for_key(key).filter(|_| velocity > 0.0);
                    if let Some((pad, engine)) = pad.zip(self.side.engine.as_mut()) {
                        engine.choke(pad);
                    }
                }
                // CC 121: the controllers back where the kit's file starts them.
                if self.side.note(event) {
                    self.side.restore_moved(|cc| self.initial[usize::from(cc)]);
                }
            }
        }
    }

    /// # Safety
    /// `proc` is the host's `clap_process` for this call.
    pub(crate) unsafe fn process(&mut self, shared: &Shared, proc: &ClapProcess) -> i32 {
        let frames = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);
        // Slept: Glue's envelope stands at the silence floor a sleep-free kit would have
        // released to (its `reset` state).
        if self.sleep_gap.skipped(proc.steady_time, frames as u32) > 0 {
            self.compressor.reset();
        }
        self.install(shared);
        self.set_parts(shared, PAD_COUNT);

        let outputs = port_channels(proc.audio_outputs, proc.audio_outputs_count, 0, 2)
            .filter(|_| frames > 0);
        let Some(outputs) = outputs else {
            return CLAP_PROCESS_CONTINUE;
        };
        let (out_l, out_r) = stereo_slices_mut(outputs, frames);
        out_l.fill(0.0);
        out_r.fill(0.0);

        // The Transients knob as the block starts; its changes follow in `transients_changes`.
        let transients_at_start = shared.transients_amount.get();
        self.transients_changes.clear();

        // A parameter comes before a note of its frame, so the note plays with the new value.
        // `at` is where the walk has rendered to.
        let mut at = 0u32;
        for step in event_walk(proc.in_events, frames) {
            match step {
                Step::Render(range) => {
                    at = range.end as u32;
                    self.side
                        .render(&mut out_l[range.clone()], &mut out_r[range]);
                }
                Step::Param(id, value) => {
                    shared.apply_value(id, value);
                    if let Some((pad, engine)) = pad_of_param(id).zip(self.side.engine.as_mut()) {
                        engine.set_part(pad as u8, part_of(shared.params_of(pad)));
                    }
                    if id == TRANSIENTS_PARAM_ID {
                        let value = shared.transients_amount.get();
                        let changes = &mut self.transients_changes;
                        if changes.len() < changes.capacity() {
                            changes.push((at, value));
                        } else if let Some(last) = changes.last_mut() {
                            last.1 = value;
                        }
                    }
                }
                Step::Note(event) => self.note(shared, at, event),
            }
        }

        for (time, key, note_id) in self.choked.drain(..) {
            send_note_end(proc.out_events, time, key, note_id);
        }
        #[cfg(test)]
        let bus = !self.voices_only;
        #[cfg(not(test))]
        let bus = true;
        if bus {
            self.bus(shared, transients_at_start, out_l, out_r);
        }

        // Nothing sounding: the bus (Glue, the Transients lookahead, Warmth) rings out to
        // quiet, after which the host may stop calling until the next hit.
        let silent = self.side.engine.as_ref().is_none_or(Engine::silent);
        if silent && !shared.loader.has_offer() {
            CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
        } else {
            CLAP_PROCESS_CONTINUE
        }
    }

    /// The output bus over the whole block: Glue, then Transients (each change in
    /// `transients_changes` on its own frame, from `transients_at_start`), then Warmth.
    fn bus(
        &mut self,
        shared: &Shared,
        transients_at_start: f32,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let glue = (shared.glue_amount.get() / 100.0).clamp(0.0, 1.0);
        self.glue.follow(glue);
        // Runs while Glue is up or still gliding down, so a Glue at rest at 0 costs nothing.
        if self.glue.target() > 0.0 || self.glue.value() > 0.0 {
            // A fixed glue recipe (4:1, 25ms attack, 120ms release, -18dB threshold); the knob
            // only scales `mix`.
            for (l, r) in out_l.iter_mut().zip(out_r.iter_mut()) {
                let mix = self.glue.tick();
                self.compressor
                    .process_stereo(l, r, -18.0, 4.0, 25.0, 120.0, 3.0, mix);
            }
            self.glue.cut_below(GLUE_SILENT);
        }

        // Always runs, 50 % included: its delay is the latency the host compensates, so it
        // can't come and go with the knob.
        self.transients
            .set_amount(punch_amount(transients_at_start));
        let mut start = 0usize;
        for &(time, value) in &self.transients_changes {
            let time = time as usize;
            if time > start {
                self.transients
                    .process_stereo(&mut out_l[start..time], &mut out_r[start..time]);
                start = time;
            }
            self.transients.set_amount(punch_amount(value));
        }
        self.transients
            .process_stereo(&mut out_l[start..], &mut out_r[start..]);

        // Smoothed inside, so a block-granular param step doesn't click; 0 is an exact bypass.
        let warmth = shared.warmth_amount.get() / 100.0;
        self.warmth.process_stereo(out_l, out_r, warmth);
    }
}

/// Tells the host the note on `key` ended at `time`: a choke cut its pad.
unsafe fn send_note_end(out_events: *const ClapOutputEvents, time: u32, key: u8, note_id: i32) {
    if out_events.is_null() {
        return;
    }
    let ev = ClapEventNote {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventNote>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_NOTE_END,
            flags: 0,
        },
        note_id,
        port_index: 0,
        channel: 0,
        key: key as i16,
        velocity: 0.0,
    };
    ((*out_events).try_push)(out_events, &ev.header);
}
