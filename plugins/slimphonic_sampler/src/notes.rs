//! Note events inside a block: the bucketed `Pending` events, which voices an address names,
//! starting, releasing and choking voices, the playback ratio of a key, and the `NOTE_END`
//! events sent back. Owns no rendering (`render`) and no markers (`regions`).

use crate::params::Params;
use crate::AudioState;
use clap_abi::*;
use clap_plugin_support::NoteMatch;

/// One bucketed event within a block, kept in event-order alongside its
/// own sample offset (`AudioState::segments`) so the block renders
/// in offset-aligned segments: a note starts or stops at its exact
/// sample. At module scope so `segments` can live on `AudioState` and be
/// drained rather than reallocated every block.
pub(crate) enum Pending {
    // The note's normalized velocity, carried to the voice's gain.
    NoteOn {
        key: u8,
        note_id: i64,
        velocity: f32,
    },
    NoteOff(NoteMatch),
    Choke(NoteMatch),
}

/// The voices a host's address names. Voices carry a key and a note id but no
/// channel (one set of voices for the instrument), so the channel is not
/// matched.
pub(crate) fn addressed(note: NoteMatch) -> impl Fn(u8, i64) -> bool {
    move |key, note_id| {
        note.key.is_none_or(|k| k == key) && note.note_id.is_none_or(|id| i64::from(id) == note_id)
    }
}

impl AudioState {
    /// Applies one note event now. Finished voices (a choke's) land in
    /// `finished_voices` for the caller to time.
    pub(crate) fn apply(&mut self, params: &Params, pending: Pending) {
        match pending {
            Pending::NoteOn {
                key,
                note_id,
                velocity,
            } => {
                let ratio = self.playback_ratio_for_note(params, key as i32);
                let envelope = params.envelope_params();
                // Read once at note-on; a later change doesn't move a playing
                // voice.
                let start_frame = self
                    .markers(params)
                    .regions(self.render_asset().frame_count())
                    .0
                    .start as f64;
                if params.keep_tempo_active() {
                    // The playhead moves by the sample-rate ratio alone, whatever the key.
                    let tempo_speed = self.asset.sample_rate as f32 / self.sample_rate as f32;
                    self.voice_pool.note_on_keep_tempo(
                        key,
                        note_id,
                        ratio,
                        envelope,
                        start_frame,
                        velocity,
                        tempo_speed,
                    );
                } else {
                    self.voice_pool.note_on_at(
                        key,
                        note_id,
                        ratio,
                        envelope,
                        start_frame,
                        velocity,
                    );
                }
                let delay = params.start_delay_frames(self.sample_rate);
                if delay > 0 {
                    self.voice_pool.delay_newest(key, delay);
                }
            }
            // Ungated whenever Envelope is off, so a note-off never chokes the
            // sample early; the release point is still recorded for
            // `LoopMode::UntilRelease`.
            Pending::NoteOff(note) => self
                .voice_pool
                .note_off_where(params.envelope_active.get() >= 0.5, addressed(note)),
            Pending::Choke(note) => self
                .voice_pool
                .choke_where(addressed(note), &mut self.finished_voices),
        }
    }

    /// The tuning ratio combined with the ratio between the asset's native
    /// rate and the session rate, so a 44.1kHz sample in a 48kHz session
    /// isn't ~9% sharp. `resampling` is deliberately rate-agnostic.
    pub(crate) fn playback_ratio_for_note(&self, params: &Params, key: i32) -> f32 {
        let tuning_ratio = resampling::playback_ratio(
            key,
            params.root_key.get().round() as i32,
            params.keyboard_tracking.get() >= 0.5,
            params.coarse_tune.get().round(),
            params.fine_tune.get(),
        );
        let sample_rate_ratio = self.asset.sample_rate as f32 / self.sample_rate as f32;
        tuning_ratio * sample_rate_ratio
    }
}

/// Moves `voices` to `notes` stamped `time`, while `notes` has room: a note-end
/// lost past it is better than an allocation in `process`.
pub(crate) fn collect_finished(
    voices: &mut Vec<(u8, i64)>,
    notes: &mut Vec<(u32, u8, i64)>,
    time: u32,
) {
    let room = notes.capacity() - notes.len();
    notes.extend(voices.drain(..).take(room).map(|(n, id)| (time, n, id)));
}

/// Sends a `CLAP_EVENT_NOTE_END` for `(note, note_id)` at `time`. A host
/// that tracks note ids matches on it; one that doesn't (this host sends
/// `-1`) falls back to `key`/`channel`.
pub(crate) unsafe fn send_note_end(
    out_events: *const ClapOutputEvents,
    time: u32,
    note: u8,
    note_id: i64,
) {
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
        note_id: note_id.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        port_index: 0,
        channel: 0,
        key: note as i16,
        velocity: 0.0,
    };
    let out = &*out_events;
    (out.try_push)(out_events, &ev.header as *const ClapEventHeader);
}
