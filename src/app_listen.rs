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

/// A listened clip, rendered by the clip player into its preview stream a chunk at a time, so a
/// press on a long clip costs a second of audio, not the clip.
pub(crate) struct ClipFeed {
    stream: std::sync::Arc<crate::audio::PreviewStream>,
    schedule: crate::audio::ClipSchedule,
    map: crate::tempo_map::TempoMap,
    rate: u32,
    /// The next song frame to render, and where the clip ends.
    next: i64,
    end: i64,
}

impl ClipFeed {
    /// Renders `secs` more of the clip (less at its end) into the stream, which ends with it.
    fn render(&mut self, secs: f64, start_as: crate::audio::Start) {
        let frames = ((secs * f64::from(self.rate)) as i64).min(self.end - self.next);
        let (schedule, map) = (&self.schedule, &self.map);
        let samples = crate::audio::render_clips(
            schedule,
            map,
            self.rate,
            self.next,
            frames as usize,
            start_as,
        );
        // The feed keeps the ring below its size, so every sample fits; a later ring-size
        // change must not drop audio silently.
        let pushed = self.stream.push(&samples);
        debug_assert_eq!(
            pushed,
            samples.len(),
            "the preview ring took part of a render"
        );
        self.next += frames;
        if self.next >= self.end {
            self.stream.finish();
        }
    }

    /// Once a frame: keeps a second queued; true while the clip has more to render.
    fn top_up(&mut self) -> bool {
        if self.next < self.end && self.stream.queued() < self.rate as usize * 2 {
            self.render(0.5, crate::audio::Start::Steady);
        }
        self.next < self.end
    }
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
            if let Some(mut feed) = self.listen_clip_feed(track, id, beat) {
                feed.render(1.0, crate::audio::Start::Ramped);
                if let Some(audio) = &self.audio {
                    audio.preview_play_stream(feed.stream.clone());
                }
                self.tracks_view.listen_feed = Some(feed);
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

    /// The pressed sample clip alone, from the press beat to its end, to be rendered by the clip
    /// player (its gain, fades and edge declick) into a stream that plays at the track's fader
    /// and pan alone, no effects; `None` until the clip's audio is rendered.
    fn listen_clip_feed(&self, track: usize, id: u64, beat: f32) -> Option<ClipFeed> {
        let audio = self.audio.as_ref()?;
        let (rate, generation) = (audio.sample_rate, audio.map_generation());
        let map = self.played_map();
        let handle = &self.tracks.get(track)?.track;
        // A silent clip is auditioned as if it played.
        let mut inst = self.tracks[track]
            .sample_instances
            .iter()
            .find(|c| c.id == id)?
            .clone();
        inst.plays = true;
        let schedule = self.clip_audio.schedule_for(
            &[inst],
            &self.sample_library,
            &map,
            (rate, generation, self.declick_clip_edges),
        )?;
        let scheduled = schedule.clips.first()?;
        // A file that cannot be read has no audio: nothing to listen to.
        scheduled.buffer.as_ref()?;
        let clip = &scheduled.clip;
        // The press may be left of the clip's start (the grid line): it plays from the start.
        let clock = crate::tempo_map::SongClock::new(&map, f64::from(rate));
        let into =
            (crate::time::frame_at_seconds(clock.seconds_at(f64::from(beat)), f64::from(rate))
                - clip.start_frame)
                .clamp(0, clip.len_frames);
        let fader = handle.output_gain() / 100.0;
        let (pan_l, pan_r) = crate::audio::pan_law(handle.pan() / 100.0);
        // Two seconds of ring: a second queued, a half-second chunk on top.
        let ring = rate as usize * 4;
        Some(ClipFeed {
            stream: std::sync::Arc::new(crate::audio::PreviewStream::with_gain(
                ring,
                Some([fader * pan_l, fader * pan_r]),
            )),
            next: clip.start_frame + into,
            end: clip.start_frame + clip.len_frames,
            schedule,
            map,
            rate,
        })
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
                self.tracks_view.listen_feed = None;
                self.stop_clip_preview();
                if let Some(audio) = &self.audio {
                    audio.preview_stop();
                }
            } else if self
                .tracks_view
                .listen_feed
                .as_mut()
                .is_some_and(ClipFeed::top_up)
            {
                crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Live);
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
