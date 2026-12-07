//! The Listen tool's song transport: a primary press and hold on a Tracks lane plays the song
//! from the grid line at or left of the pointer, and letting go stops it and puts the playhead
//! and the start position back. It starts no take and sends no Link start, so it is refused
//! wherever a plain Play would do more than play.

use eframe::egui;

use crate::loop_range::TransportStart;
use crate::midi_sync::SyncMode;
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
        if !self.start_engine_playing() {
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

    /// The texts key of why Listen cannot play now: only a stopped song with no take, no
    /// external clock and no export in the way is listened to.
    fn listen_refusal(&self) -> Option<&'static str> {
        let counting_in = self.audio.as_ref().is_some_and(|a| a.is_counting_in());
        if self.export_running() {
            Some("tracks.listen_refused.exporting")
        } else if self.midi_sync.settings().mode == SyncMode::FollowClock {
            Some("tracks.listen_refused.following")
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
        let Some(listening) = self.tracks_view.listening else {
            return;
        };
        if !self.playing || self.recording {
            self.tracks_view.listening = None;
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
        }
    }
}
