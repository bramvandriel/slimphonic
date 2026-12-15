//! The Listen tool's song transport: a primary press and hold on a Tracks lane plays the song
//! from the grid line at or left of the pointer, and letting go stops it and puts the playhead
//! and the start position back. It starts no take and sends no Link start, so it is refused
//! wherever a plain Play would do more than play. A press on a sample clip plays that clip
//! alone through the Browser's preview voice instead, and one on a MIDI clip plays that placement
//! alone on its own track through the clip preview (one tempo, so a tempo ramp inside it is not
//! followed); neither starts a transport.

use eframe::egui;

use crate::loop_range::TransportStart;
use crate::ui::widgets::EditTool;
use crate::{texts, ClipKind, SlimphonicApp};

/// A Listen press in progress: what the transport gets back when it ends.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Listening {
    pub(crate) playhead: f32,
    pub(crate) transport_start: TransportStart,
    /// A sample or MIDI clip played alone: the transport never ran.
    pub(crate) clip: bool,
}

/// What a Listen press on a lane reports: the grid line it started from and the clip drawn on
/// top there (track index, kind, instance id), if any.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ListenPress {
    pub(crate) beat: f32,
    pub(crate) clip: Option<(usize, ClipKind, u64)>,
}

impl ListenPress {
    /// A press on the empty lane: the whole song from `beat`.
    #[cfg(test)]
    pub(crate) const fn song(beat: f32) -> Self {
        Self { beat, clip: None }
    }
}

impl SlimphonicApp {
    /// A fresh Listen press on a lane, starting at `beat`: plays, or says in the Status bar
    /// why it does not.
    pub(crate) fn start_listening(&mut self, press: ListenPress) {
        let beat = press.beat;
        if self.tracks_view.listening.is_some() {
            return;
        }
        if let Some(why) = self.listen_refusal(press.clip.is_some()) {
            self.status.warn(texts::text(why));
            return;
        }
        let remembered = Listening {
            playhead: self.playhead_beats,
            transport_start: self.transport_start,
            clip: press.clip.is_some(),
        };
        self.stop_clip_preview();
        self.stop_clip_play();
        if let Some((track, ClipKind::Midi, id)) = press.clip {
            self.start_placement_preview(track, id, beat);
            self.tracks_view.listening = Some(remembered);
            return;
        }
        if let Some((track, _, id)) = press.clip {
            // A clip not rendered yet plays nothing; the press still ends on release.
            if let Some((buffer, start, end, gain)) = self.listen_clip_span(track, id, beat) {
                if let Some(audio) = &self.audio {
                    audio.preview_play_span(buffer, start, end, gain);
                }
            }
            self.tracks_view.listening = Some(remembered);
            return;
        }
        // Before the engine plays, so not even a first Start leaves.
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

    /// The pressed sample clip's cached buffer, the frames of it from the press beat to the
    /// clip's trimmed end, and its linear (left, right) gains: the clip's gain times the track's
    /// fader and pan, no effects; `None` until the buffer is rendered.
    fn listen_clip_span(
        &self,
        track: usize,
        id: u64,
        beat: f32,
    ) -> Option<(
        std::sync::Arc<crate::audio::AudioBuffer>,
        usize,
        usize,
        [f32; 2],
    )> {
        let rate = self.audio.as_ref()?.sample_rate;
        let map = self.played_map();
        let t = self.tracks.get(track)?;
        let handle = &t.track;
        let instances = &t.sample_instances;
        let inst = instances.iter().find(|c| c.id == id)?;
        let lib = self
            .sample_library
            .iter()
            .find(|c| c.id == inst.sample_id)?;
        // A silent clip is auditioned as if it played.
        let mut as_played = instances.clone();
        as_played.iter_mut().find(|c| c.id == id)?.plays = true;
        let clip =
            crate::clip_mix::resolve_track(&as_played, &self.sample_library, &map, rate, false)
                .into_iter()
                .find(|r| r.id == id)?;
        let key = crate::app_clip_audio::ClipAudioKey::of(
            inst.sample_id,
            inst.stretch_ratio(lib.tempo_bpm, &map),
        );
        let buffer = self.clip_audio.cache.get(&key, rate)?.clone();
        // The press may be left of the clip's start (the grid line): it plays from the start.
        let clock = crate::tempo_map::SongClock::new(&map, f64::from(rate));
        let into =
            (crate::time::frame_at_seconds(clock.seconds_at(f64::from(beat)), f64::from(rate))
                - clip.start_frame)
                .clamp(0, clip.len_frames);
        let start = (clip.source_offset_frames + into) as usize;
        let end = (clip.source_offset_frames + clip.len_frames) as usize;
        let fader = clip.gain * handle.output_gain() / 100.0;
        let (pan_l, pan_r) = crate::audio::pan_law(handle.pan() / 100.0);
        Some((buffer, start, end, [fader * pan_l, fader * pan_r]))
    }

    /// The texts key of why Listen cannot play now: only a stopped song with no take and no
    /// export in the way is listened to. A clip press starts no transport, so an armed track
    /// does not refuse it.
    fn listen_refusal(&self, clip: bool) -> Option<&'static str> {
        let counting_in = self.audio.as_ref().is_some_and(|a| a.is_counting_in());
        if self.export_running() {
            Some("tracks.listen_refused.exporting")
        } else if self.playing || counting_in || self.link.launch.is_some() {
            Some("tracks.listen_refused.playing")
        } else if self.recording || self.takes.take_running() {
            Some("tracks.listen_refused.recording")
        } else if !clip && self.take_would_start(true) {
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
        // A song listen ends when playing stopped, a clip listen when playing started.
        let ended = self.playing == listening.clip || self.recording;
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
        if listening.clip {
            if ended || over {
                self.tracks_view.listening = None;
                self.stop_clip_preview();
                if let Some(audio) = &self.audio {
                    audio.preview_stop();
                }
            }
            return;
        }
        if ended {
            self.tracks_view.listening = None;
            self.end_local_clock_out();
            return;
        }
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

    /// The offline render is running, a Listen or a Groovebox Play plays: the song plays here
    /// only, with nothing sent to Link peers or as MIDI clock and no outside clock steering it.
    pub(crate) fn plays_locally(&self) -> bool {
        self.tracks_view.listening.is_some_and(|l| !l.clip)
            || self.groovebox_play.is_some()
            || self.audio.as_ref().is_some_and(|a| a.is_rendering())
    }

    /// After the stop: the MIDI clock out may send again; its generator keeps the first enabled
    /// block silent, so the stop's own seek back is not sent.
    pub(crate) fn end_local_clock_out(&self) {
        if let Some(audio) = &self.audio {
            audio.set_clock_out_shared(true);
        }
    }
}
