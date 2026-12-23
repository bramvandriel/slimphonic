//! The recording-take state: audio takes, MIDI takes, automation takes and the
//! bookkeeping around them. Written by `app_inputs.rs`, `app_midi_record.rs` and
//! `app_midi_links.rs` once per frame.

use crate::app_midi_record::MIN_NOTE_BEATS;
use crate::{app_inputs, app_midi_links, audio_input, midi_take, parameters, take_drift};

pub(crate) struct Takes {
    /// One entry per track currently recording a take -- see
    /// `app_inputs::update_recording`/`take_writer.rs`.
    pub(crate) active_takes: std::collections::HashMap<u64, app_inputs::ActiveTake>,
    /// `playing` as `update_recording` last saw it: a take armed on the
    /// frame playback starts begins exactly where it starts.
    pub(crate) recording_saw_playing: bool,
    /// The running MIDI takes by the id of the track whose lane gets the
    /// clip (`app_midi_record.rs`), outside the library until Stop.
    pub(crate) midi_takes: std::collections::HashMap<u64, midi_take::MidiTake>,
    /// Linked knobs moved during the running take, by parameter
    /// (`app_midi_links.rs`): turned into automation clips at Stop.
    pub(crate) automation_takes:
        std::collections::HashMap<parameters::ParameterId, app_midi_links::AutomationTake>,
    /// Keys down before their take began, by (lane, device, channel, note):
    /// the song beat and velocity of the note-on. A take that starts while
    /// they are held records them from the clip's first beat.
    pub(crate) midi_held_before: std::collections::HashMap<(u64, u16, u8, u8), (f64, u8)>,
    /// `playing` and `recording` as `update_midi_recording` last saw them,
    /// to catch a Stop and a punch-out.
    pub(crate) midi_saw_playing: bool,
    pub(crate) midi_saw_recording: bool,
    /// The engine's playhead as the last frame saw it, to catch a wrap.
    pub(crate) midi_last_playhead: f32,
    /// Each capture device's record offset from the app settings, by
    /// source id (`settings::load_input_record_offsets`).
    pub(crate) record_offsets_us: std::collections::HashMap<String, i64>,
    /// Per capture device (`InputClock::device`) with takes running: its
    /// output-to-input frame map, shared by those takes (`take_drift`).
    pub(crate) take_maps: std::collections::HashMap<usize, take_drift::DeviceTakeMap>,
    /// Placed takes whose writer is still `fsync`ing (`app_inputs::
    /// SyncingTake`).
    pub(crate) syncing_takes: Vec<app_inputs::SyncingTake>,
    /// Tracks whose take a failure ended (a failed write, a dead
    /// capture) or whose Lane another installation holds: no new take starts there until the
    /// track stops wanting one (Stop, disarm), or every frame would retry and fail again.
    pub(crate) takes_held_off: std::collections::HashSet<u64>,
    /// Per track: which capture (by address) and what it had lost when
    /// last folded into the dropout counters (`app_inputs::
    /// collect_input_losses`).
    pub(crate) input_losses_seen: std::collections::HashMap<u64, (usize, audio_input::InputLosses)>,
    /// The "Recording stopped: ..." note of the last stop nobody asked for, until the next
    /// backend check (`app_inputs::reconcile_input_backend`) carries it into its own notice.
    pub(crate) stopped_note: Option<String>,
}

impl Takes {
    pub(crate) fn new() -> Self {
        Self {
            active_takes: std::collections::HashMap::new(),
            recording_saw_playing: false,
            midi_takes: std::collections::HashMap::new(),
            automation_takes: std::collections::HashMap::new(),
            midi_held_before: std::collections::HashMap::new(),
            midi_saw_playing: false,
            midi_saw_recording: false,
            midi_last_playhead: 0.0,
            record_offsets_us: crate::settings::load_input_record_offsets(),
            take_maps: std::collections::HashMap::new(),
            syncing_takes: Vec::new(),
            takes_held_off: std::collections::HashSet::new(),
            input_losses_seen: std::collections::HashMap::new(),
            stopped_note: None,
        }
    }

    /// Whether a take runs (not yet stopping) on any track: the transport
    /// then wraps only at a loop range the take began before the end of.
    pub(crate) fn take_running(&self) -> bool {
        self.active_takes.values().any(|take| take.stop.is_none())
    }

    /// Shutdown: ends every take and waits until its file is on disk, the
    /// one place a GUI-side caller waits on a writer. Nothing is placed:
    /// the app is closing; the files stay in the machine folder's `takes/`, and nothing adopts
    /// them by itself (a song that names one finds it there). Quit is refused while recording:
    /// this is the exit that cannot be.
    pub(crate) fn finish_takes_for_exit(&mut self) {
        for take in self.active_takes.values() {
            // Frame 0 is behind every window: the take ends where it is.
            take.capture.end_take(0);
            take.writer.request_stop();
        }
        for (_, take) in self.active_takes.drain() {
            take.writer.join();
        }
        for take in self.syncing_takes.drain(..) {
            take.writer.join();
        }
    }

    #[cfg(test)]
    pub(crate) fn start_midi_take(&mut self) {
        let take = midi_take::MidiTake::start(1, 0.0, 0.0, std::iter::empty());
        self.midi_takes.insert(1, take);
    }

    /// Whether a MIDI take runs on any track: the transport doesn't loop
    /// past its range then unless it started inside it (`schedule::no_wrap`).
    pub(crate) fn midi_take_running(&self) -> bool {
        !self.midi_takes.is_empty()
    }

    /// The notes of the running takes as placed notes for the audio
    /// thread, so what pass one recorded is heard in pass two, moved by
    /// `quantize` as the clip made on Stop will be. A note still held has
    /// no end yet and waits.
    pub(crate) fn running_take_notes(
        &self,
        lane: u64,
        quantize: Option<midi_take::RecordQuantize>,
    ) -> Vec<crate::audio::PlacedMidiNote> {
        let Some(take) = self.midi_takes.get(&lane) else {
            return Vec::new();
        };
        let origin = take.start_bar_beat;
        let start = |start| match quantize {
            Some(quantize) => quantize.start(start, origin, take.wrapped_range()),
            None => start,
        };
        take.closed_notes()
            .map(|n| crate::audio::PlacedMidiNote {
                note: n.note,
                start_beat: origin + start(n.start_beat),
                length_beats: n.length_beats.max(MIN_NOTE_BEATS),
                velocity: n.velocity,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Default::default(),
                bypass: false,
            })
            .collect()
    }
}
