use crate::tempo_map::{SongClock, TempoMap};

/// The transport state for one block, rebuilt fresh on every `render()`.
/// `repr(C)` and pointer-free: a sandboxed plugin's job carries a copy across
/// the shared block (`plugin_sandbox/wire.rs`).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TransportInfo {
    /// The map's tempo at the block's first frame.
    pub tempo_bpm: f32,
    /// How much the tempo grows per frame across the block (BPM), 0 on a flat map: CLAP's
    /// `tempo_inc`.
    pub tempo_inc: f64,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
    pub playing: bool,
    /// Song position, in beats, at the start of this block.
    pub song_pos_beats: f64,
    /// The cycle this block's position plays, in beats: playback wraps
    /// from `loop_end_beats` (the loop range's end, or the song end once
    /// the playhead is past the range) to `loop_start_beats`. Both 0 when
    /// the engine does not loop.
    pub loop_start_beats: f64,
    pub loop_end_beats: f64,
    /// A take is being recorded.
    pub recording: bool,
    /// The engine runs on past the loop range and the song end (an audio
    /// take, or a MIDI take outside its range); `false` while a loop plays,
    /// whatever `recording` says.
    pub no_wrap: bool,
    /// Song position in samples at the start of this block (what
    /// `song_pos_beats` is in beats; follows seeks and loop wraps).
    pub playhead_samples: u64,
    /// The engine's monotonic output frame at the start of this block; never
    /// rewinds, so a plugin has a continuous clock across seeks and loops.
    pub frame_clock: u64,
    /// `CLOCK_MONOTONIC` nanoseconds when the engine started this block
    /// (`live_events::now_ns`), VST3's `systemTime`; 0 when unknown (a
    /// block rendered outside the engine: a warm-up, an offline flush).
    pub system_time_ns: i64,
    /// The engine's block serial for this block (`EngineShared::block_serial`): which
    /// heard values are current (`EffectControl::delivered_value`). 0 outside the engine.
    pub block_serial: u64,
    /// The block has no deadline (an offline render, JACK freewheel): a sandboxed plugin's
    /// output is waited for instead of playing late.
    pub offline: bool,
}

impl TransportInfo {
    /// The transport as audio `upstream_frames` late sees it: the song
    /// position that audio carries at the start of the block, so a
    /// tempo-synced effect fed by a latent path lands on the beat at the
    /// output. Only while playing; a stopped transport has no position to
    /// line up. Before the song start the beat position goes negative
    /// (the audio there is silence, and a plugin counting beats keeps a
    /// continuous clock); the sample position saturates at 0.
    ///
    /// `frames_since_wrap` is how long ago the loop wrapped (`u64::MAX`
    /// when nothing wrapped since the last seek or start): the part of
    /// the delayed audio that is older than the wrap carries the
    /// pre-wrap position, near the loop end. The rest of that one block
    /// still runs on past the loop end in the plugin's own count.
    pub fn delayed(
        &self,
        map: &TempoMap,
        upstream_frames: u32,
        sample_rate: u32,
        frames_since_wrap: u64,
    ) -> Self {
        if !self.playing || upstream_frames == 0 {
            return *self;
        }
        let rate = sample_rate.max(1) as f64;
        let clock = SongClock::new(map, rate);
        let late_secs = upstream_frames as f64 / rate;
        let loop_beats = self.loop_end_beats - self.loop_start_beats;
        let wrapped = loop_beats > 0.0 && frames_since_wrap < upstream_frames as u64;
        let mut beats = map.beat_before(self.song_pos_beats, late_secs);
        let mut samples = self.playhead_samples as i64 - upstream_frames as i64;
        if wrapped {
            if map.is_flat() {
                beats += loop_beats;
            } else {
                // The audio is older than the wrap: it sits before the loop end by what
                // the wrap has not yet covered.
                let before_end = (upstream_frames as u64 - frames_since_wrap) as f64 / rate;
                beats = map.beat_before(self.loop_end_beats, before_end);
            }
            samples += clock.frames_between(self.loop_start_beats, self.loop_end_beats);
        }
        Self {
            song_pos_beats: beats,
            playhead_samples: samples.max(0) as u64,
            tempo_bpm: if map.is_flat() {
                self.tempo_bpm
            } else {
                map.bpm_at(beats) as f32
            },
            ..*self
        }
    }
}

/// Anything that can be plugged into a track's instrument slot. Every
/// instrument is a real CLAP (or VST3) plugin.
pub trait Instrument: Send {
    /// A note-on to apply at the start of the next rendered block.
    fn note_on(&mut self, note: u8, velocity: u8);
    fn note_off(&mut self, note: u8);
    /// Sample-accurate variants: `offset_frames` is where inside the
    /// *next* rendered block the event lands (`0..frame_count`, clamped
    /// by the implementor). `audio::mix_callback` uses these for
    /// piano-roll/sample-clip scheduling so an onset isn't quantized to
    /// the buffer size, and live MIDI input arrives through them too.
    /// `live` is true only for an event a person just played (hardware
    /// controller, on-screen keys), false for one the scheduler read from
    /// a clip; a format that can tell the plugin (CLAP's `IS_LIVE`) does,
    /// the others ignore it. `channel` is the MIDI channel 0..16 and a
    /// note-off's `velocity` its release velocity; callers pass the note's
    /// own channel and release velocity. The defaults forward
    /// to the plain versions, so a test mock or an instrument without
    /// sub-block timing needs nothing extra.
    fn note_on_at(&mut self, note: u8, velocity: u8, channel: u8, offset_frames: u32, live: bool) {
        let _ = (channel, offset_frames, live);
        self.note_on(note, velocity);
    }
    fn note_off_at(&mut self, note: u8, velocity: u8, channel: u8, offset_frames: u32, live: bool) {
        let _ = (velocity, channel, offset_frames, live);
        self.note_off(note);
    }
    /// A per-note expression (`value` in the kind's own range, see
    /// `NoteExpressionKind::range`) for the note just started with
    /// `note_on_at` at the same `offset_frames`. `note_id` is the id the
    /// note-on carried, -1 for none. Default no-op: formats and plugins
    /// without note expressions ignore it.
    #[allow(clippy::too_many_arguments)]
    fn note_expression_at(
        &mut self,
        note: u8,
        channel: u8,
        note_id: i32,
        kind: crate::midi_clip::NoteExpressionKind,
        value: f32,
        offset_frames: u32,
        live: bool,
    ) {
        let _ = (note, channel, note_id, kind, value, offset_frames, live);
    }
    /// Flags (`note_log::TapEvent`'s) for every event sent until the next call; only the
    /// MIDI effects stage's collecting `note_log::RecordingSink` keeps them, an instrument
    /// ignores them. Set through `note_log::send_bypassing`.
    fn set_event_flags(&mut self, _flags: u8) {}
    /// A MIDI CC (clip-bound automation and hardware controllers).
    /// Default no-op.
    fn control_change(&mut self, _cc: u8, _value: u8) {}
    /// A 14-bit pitch bend (8192 = center). Default no-op.
    fn pitch_bend(&mut self, _value_14bit: u16) {}
    /// `control_change` at a frame offset into the next block; see
    /// `note_on_at` for `channel` and `live`. The default ignores all
    /// three.
    fn control_change_at(
        &mut self,
        cc: u8,
        value: u8,
        channel: u8,
        offset_frames: u32,
        live: bool,
    ) {
        let _ = (channel, offset_frames, live);
        self.control_change(cc, value);
    }
    /// `pitch_bend` at a frame offset into the next block; see
    /// `note_on_at`. The default ignores `channel`, the offset and `live`.
    fn pitch_bend_at(&mut self, value_14bit: u16, channel: u8, offset_frames: u32, live: bool) {
        let _ = (channel, offset_frames, live);
        self.pitch_bend(value_14bit);
    }
    /// Renders `output.len() / out_channels` frames, *adding* into
    /// `output`, scaled by `gain_l`/`gain_r`. The engine passes unity and
    /// ramps the track's input stage over the result itself.
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        transport: &TransportInfo,
    );
    /// Silences every voice immediately (transport Stop), leaving the
    /// instrument ready for input.
    fn reset(&mut self);
    /// Downcast to the concrete type for format-specific calls.
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
    /// See `effects::Effect::deliver_pending_params`.
    fn deliver_pending_params(&mut self) {}
    /// Note and MIDI events refused for want of room since the last call, for
    /// `DropoutCounters::midi_events_dropped` (audio thread, after `render`).
    fn take_dropped_events(&mut self) -> u64 {
        0
    }
    /// See `effects::Effect::flush_params_offline`.
    fn flush_params_offline(&mut self) {}
    /// See `effects::Effect::reactivate`; a refused instrument renders
    /// silence.
    fn reactivate(&mut self, _sample_rate: u32) -> bool {
        true
    }
    /// This instrument's parameters as `ParamCell`s, so the automation
    /// pass can write through `&dyn Instrument`.
    fn param_cells(&self) -> &[crate::effects::ParamCell] {
        &[]
    }
}
