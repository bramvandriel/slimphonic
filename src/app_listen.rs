//! The Listen tool's song transport: a primary press and hold on a Tracks lane plays the song
//! from the grid line at or left of the pointer, and letting go stops it and puts the playhead
//! and the start position back. It starts no take and sends no Link start, so it is refused
//! wherever a plain Play would do more than play.

use eframe::egui;

use crate::loop_range::TransportStart;
use crate::ui::widgets::EditTool;
use crate::{texts, SlimphonicApp};

/// A Listen press in progress: what the transport gets back when it ends.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Listening {
    pub(crate) playhead: f32,
    pub(crate) transport_start: TransportStart,
}

impl SlimphonicApp {
    /// A fresh Listen press on a lane, starting at `beat`: plays, or says in the Status bar
    /// why it does not.
    pub(crate) fn start_listening(&mut self, beat: f32) {
        if self.tracks_view.listening.is_some() {
            return;
        }
        if let Some(why) = self.listen_refusal() {
            self.status.warn(texts::text(why));
            return;
        }
        let remembered = Listening {
            playhead: self.playhead_beats,
            transport_start: self.transport_start,
        };
        self.stop_clip_preview();
        self.stop_clip_play();
        // Before the engine plays, so not even a first Start leaves.
        self.tracks_view.clock_out_resumes_after = None;
        if let Some(audio) = &self.audio {
            audio.set_clock_out_shared(false);
        }
        if !self.start_engine_playing() {
            self.end_local_clock_out();
            return;
        }
        // Playing, as Play does, so a Space meanwhile stops once, not twice; the end puts the
        // remembered start position back.
        self.transport_start.play_or_pause();
        if let Some(audio) = &self.audio {
            audio.seek(beat);
        }
        self.playhead_beats = beat;
        self.tracks_view.listening = Some(remembered);
    }

    /// The texts key of why Listen cannot play now: only a stopped song with no take and no
    /// export in the way is listened to.
    fn listen_refusal(&self) -> Option<&'static str> {
        let counting_in = self.audio.as_ref().is_some_and(|a| a.is_counting_in());
        if self.export_running() {
            Some("tracks.listen_refused.exporting")
        } else if self.playing || counting_in || self.link.launch.is_some() {
            Some("tracks.listen_refused.playing")
        } else if self.recording || self.takes.take_running() {
            Some("tracks.listen_refused.recording")
        } else if self.take_would_start(true) {
            Some("tracks.listen_refused.armed")
        } else {
            None
        }
    }

    /// Once a frame while listening: a level check, not a release event. Ends the sound when
    /// the button is up, the window lost focus, the tool changed, Escape was pressed or a
    /// dialog opened; a transport command (Space, Record, Stop, Pause) that ran meanwhile
    /// wins, and only the state is dropped.
    pub(crate) fn update_listening(&mut self, ctx: &egui::Context) {
        self.resume_clock_out();
        let Some(listening) = self.tracks_view.listening else {
            return;
        };
        if !self.playing || self.recording {
            self.tracks_view.listening = None;
            self.end_local_clock_out();
            return;
        }
        let (held, focused, escape) = ctx.input(|i| {
            (
                i.pointer.primary_down(),
                i.focused,
                i.key_pressed(egui::Key::Escape),
            )
        });
        let over = !held
            || !focused
            || escape
            || self.tracks_view.tool != EditTool::Listen
            || crate::ui::window_placement::modal_dialog_showing(ctx);
        if over {
            // A parked clip play would jump its editor's playhead; it is not ours to end.
            let parked = self.clip_play_parked.take();
            self.stop_all_at(listening.playhead);
            self.clip_play_parked = parked;
            self.transport_start = listening.transport_start;
            self.tracks_view.listening = None;
            self.end_local_clock_out();
        }
    }

    /// The offline render is running or a Listen plays: the song plays here only, with nothing
    /// sent to Link peers or as MIDI clock and no outside clock steering it.
    pub(crate) fn plays_locally(&self) -> bool {
        self.tracks_view.listening.is_some()
            || self.audio.as_ref().is_some_and(|a| a.is_rendering())
    }

    /// After the stop: the MIDI clock out may send again, once the stop's own blocks (its seek
    /// back would send a Song Position) have passed.
    fn end_local_clock_out(&mut self) {
        self.tracks_view.clock_out_resumes_after = self.audio.as_ref().map(|a| a.block_serial());
    }

    fn resume_clock_out(&mut self) {
        let (Some(at), Some(audio)) = (self.tracks_view.clock_out_resumes_after, &self.audio)
        else {
            return;
        };
        if audio.block_serial() >= at + 2 {
            audio.set_clock_out_shared(true);
            self.tracks_view.clock_out_resumes_after = None;
        }
    }
}
