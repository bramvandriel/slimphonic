//! Note events inside a block: the bucketed `Pending` events, which voices an address names,
//! starting (a sample in Playback mode, a key's slice in Slicer mode), releasing and choking
//! voices, the playback ratio of a key, and the `NOTE_END` events sent back. Owns no rendering
//! (`render`) and no markers (`regions`).

use crate::params::Params;
use crate::AudioState;
use clap_abi::*;
use clap_plugin_support::NoteMatch;
use resampling::{ExpressionKind, VoiceSpan};
use sample_asset::{SLICE_FADE_IN_SECS, SLICE_FADE_OUT_SECS};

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
    /// One of the note's own expressions (pan, tuning, pressure, brightness).
    Expression {
        note: NoteMatch,
        kind: ExpressionKind,
        value: f64,
    },
}

/// The voices a host's address names. Voices carry a key and a note id but no
/// channel (one set of voices for the instrument), so the channel is not
/// matched.
pub(crate) fn addressed(note: NoteMatch) -> impl Fn(u8, i64) -> bool {
    move |key, note_id| {
        note.key.is_none_or(|k| k == key) && note.note_id.is_none_or(|id| i64::from(id) == note_id)
    }
}

/// What a Mode change fades every sounding voice over.
pub(crate) const MODE_FADE_SECS: f32 = 0.005;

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
                if params.slicer_mode() {
                    if !self.slice_on(params, key, note_id, velocity) {
                        return;
                    }
                } else {
                    self.sample_on(params, key, note_id, velocity);
                }
                let delay = params.start_delay_frames(self.sample_rate);
                if delay > 0 {
                    self.voice_pool.delay_newest(key, delay);
                }
            }
            Pending::NoteOff(note) if params.slicer_mode() => self.slice_off(params, note),
            // Ungated for an Envelope-off one-shot, so a note-off never chokes the sample
            // early; the release point is still recorded for `LoopMode::UntilRelease`.
            Pending::NoteOff(note) => self
                .voice_pool
                .note_off_where(params.note_off_releases(), addressed(note)),
            // In Slicer mode no slice stops with a click (B23): the choke fades.
            Pending::Choke(note) if params.slicer_mode() => {
                let frames = self.fade_frames(SLICE_FADE_OUT_SECS);
                self.voice_pool.fade_out_where(addressed(note), frames);
            }
            Pending::Choke(note) => self
                .voice_pool
                .choke_where(addressed(note), &mut self.finished_voices),
            // A key-only address (what this host sends) names the newest voice on that key,
            // not an older one still in its release.
            Pending::Expression {
                note:
                    NoteMatch {
                        key: Some(key),
                        note_id: None,
                        ..
                    },
                kind,
                value,
            } => self.voice_pool.express_newest(key, kind, value),
            Pending::Expression { note, kind, value } => {
                self.voice_pool.express_where(addressed(note), kind, value)
            }
        }
    }

    /// Playback mode's note-on: the sample from Play Start, at the key's pitch.
    fn sample_on(&mut self, params: &Params, key: u8, note_id: i64, velocity: f32) {
        let ratio = self.playback_ratio_for_note(params, key as i32);
        let envelope = params.envelope_params();
        // Read once at note-on; a later change doesn't move a playing
        // voice.
        let start_frame = self.markers(params).regions(self.sample_frames()).0.start as f64;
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
            self.voice_pool
                .note_on_at(key, note_id, ratio, envelope, start_frame, velocity);
        }
    }

    /// Slicer mode's note-on: `key`'s slice, if it has one (Mono fading the sounding ones
    /// first), from its start to its own end
    /// (never the pool's: Slicer mode sets none) with the slice fades, at the sample's own
    /// pitch plus Step, Fine and the slice's pitch (Root and Key track do not apply), at the
    /// velocity times the slice's gain. Always through the pool's playhead, never a
    /// stretcher (`keep_tempo_active` is false here). `false` for a key without a slice.
    fn slice_on(&mut self, params: &Params, key: u8, note_id: i64, velocity: f32) -> bool {
        let Some(slice) = self.slices.for_key(key).copied() else {
            return false;
        };
        if params.slice_voices.get() >= 0.5 {
            // Mono: the sounding slices fade out as this one starts.
            let frames = self.fade_frames(SLICE_FADE_OUT_SECS);
            self.voice_pool.fade_out_all(frames);
        }
        let (start_frame, end_frame) = self.slice_span(params, &slice);
        let ratio = self.tuned_ratio(params, key as i32, false);
        let tune = (slice.pitch / 12.0).exp2();
        let fade_in_frames = self.fade_frames(SLICE_FADE_IN_SECS);
        // The slice's own ending fades over Release; never longer than the slice less its fade in.
        let slice_frames = ((end_frame - start_frame).abs() / f64::from(ratio * tune)) as usize;
        let end_fade_frames = self
            .fade_frames(params.slice_end_fade_secs())
            .min(slice_frames.saturating_sub(fade_in_frames));
        let span = VoiceSpan {
            start_frame,
            end_frame: Some(end_frame),
            end_fade_frames,
            fade_in_frames,
            tune,
        };
        self.voice_pool.note_on_slice(
            key,
            note_id,
            ratio,
            params.envelope_params(),
            velocity * slice.gain,
            span,
        );
        true
    }

    /// Slicer mode's note-off: One-shot ignores one for a key but fades on a wildcard key (a
    /// host's "all notes off"); Gate releases through the envelope's Release, or with the
    /// Envelope switch off fades over the slice fade-out.
    fn slice_off(&mut self, params: &Params, note: NoteMatch) {
        let gate = params.slice_trigger.get() >= 0.5;
        if !gate && note.key.is_some() {
            return;
        }
        if gate && params.envelope_active.get() >= 0.5 {
            self.voice_pool.note_off_where(true, addressed(note));
        } else {
            let frames = self.fade_frames(SLICE_FADE_OUT_SECS);
            self.voice_pool.fade_out_where(addressed(note), frames);
        }
    }

    /// Play Through went off: the slice voices that only still sound because of it end where
    /// their own slice does (at once, with a fade, when already past it).
    pub(crate) fn end_play_through(&mut self, params: &Params) {
        let mut ends = [None; 128];
        for (key, end) in ends.iter_mut().enumerate() {
            *end = (self.slices.for_key(key as u8).copied())
                .map(|slice| self.slice_span(params, &slice).1);
        }
        let frames = self.fade_frames(SLICE_FADE_OUT_SECS);
        self.voice_pool
            .retarget_ends(|note| ends[usize::from(note) & 127], frames);
    }

    /// `secs` in output frames, at least one.
    pub(crate) fn fade_frames(&self, secs: f32) -> usize {
        (f64::from(secs) * self.sample_rate).round().max(1.0) as usize
    }

    /// The tuning ratio combined with the ratio between the asset's native
    /// rate and the session rate, so a 44.1kHz sample in a 48kHz session
    /// isn't ~9% sharp. `resampling` is deliberately rate-agnostic.
    pub(crate) fn playback_ratio_for_note(&self, params: &Params, key: i32) -> f32 {
        self.tuned_ratio(params, key, params.keyboard_tracking.get() >= 0.5)
    }

    /// The sample's own pitch, plus Step and Fine, plus `key` from Root when `tracking`. An
    /// installed build that carries the tune (`DeriveRequest::tune_cents`) already sounds it,
    /// so it never counts twice; a note struck while a rebuild is in flight plays the
    /// installed build's tune.
    fn tuned_ratio(&self, params: &Params, key: i32, tracking: bool) -> f32 {
        let baked = self
            .derived
            .as_ref()
            .is_some_and(|d| d.request.tune_cents.is_some());
        let (coarse, fine) = if baked {
            (0.0, 0.0)
        } else {
            (params.coarse_tune.get().round(), params.fine_tune.get())
        };
        let tuning_ratio = resampling::playback_ratio(
            key,
            params.root_key.get().round() as i32,
            tracking,
            coarse,
            fine,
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
