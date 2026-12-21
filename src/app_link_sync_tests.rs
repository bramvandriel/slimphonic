//! Ableton Link in the session, on the fake backend and a `FakeLink` (no sockets, no network).

use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::link_sync::{FakeLink, LinkError, LinkSession, Request, Stamp};
use crate::midi::DeviceId;
use crate::midi_sync::{MidiSync, MidiSyncSettings, SyncChoice, SyncMode};
use crate::{settings, SlimphonicApp};
use eframe::egui;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use test_tmp::TestDir;

mod lock;

const BLOCK: usize = 256;

/// An app on the fake backend whose Link factory hands out clones of `fake`.
struct Rig {
    app: SlimphonicApp,
    driver: FakeDriver,
    fake: FakeLink,
    ctx: egui::Context,
}

const MAX_SETTLE_STEPS: usize = 20;

fn rig(session_bpm: f64) -> Rig {
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
    app.tempo_bpm = 120.0;
    let fake = FakeLink::new(session_bpm);
    let handed = fake.clone();
    app.link.factory = Box::new(move |_| Ok(Box::new(handed.clone())));
    Rig {
        app,
        driver,
        fake,
        ctx,
    }
}

impl Rig {
    /// One frame with a running callback: a block, then the frame's Link and tempo-row passes.
    fn step(&mut self) {
        assert!(self.driver.pump(BLOCK));
        self.app.ui_time += BLOCK as f64 / 48_000.0;
        self.frame();
    }

    /// Steps until the session reads `bpm`, at most `MAX_SETTLE_STEPS`: the engine drops a stamp
    /// whose clock reads were far apart, so a later tick carries the change. The caller asserts.
    fn step_until_session_tempo(&mut self, bpm: f64) {
        for _ in 0..MAX_SETTLE_STEPS {
            self.step();
            if self.session_tempo() == bpm {
                break;
            }
        }
    }

    fn frame(&mut self) {
        self.app.poll_midi_sync(&self.ctx);
        self.app.poll_link_sync(&self.ctx);
        self.app.refresh_tempo_row();
    }

    fn session_tempo(&self) -> f64 {
        self.app
            .audio
            .as_ref()
            .unwrap()
            .link()
            .reading()
            .expect("a stamp was published")
            .stamp
            .tempo_bpm
    }

    fn status(&self) -> String {
        self.app.status.text().unwrap_or_default().to_string()
    }
}

fn in_temp_settings(f: impl FnOnce()) {
    settings::with_temp_config_home(f);
}

#[test]
fn a_tempo_edit_with_link_on_reaches_the_session_as_one_undo_step() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        r.app.set_link_enabled(true, &r.ctx);
        r.step();
        r.app.set_start_tempo(97.0, false);
        r.step_until_session_tempo(97.0);
        assert_eq!(r.session_tempo(), 97.0);
        assert_eq!(r.app.tempo_bpm, 97.0);
        r.app.undo();
        r.step_until_session_tempo(120.0);
        assert_eq!(r.app.tempo_bpm, 120.0);
        assert_eq!(r.session_tempo(), 120.0, "undo posts the old tempo again");
        r.app.redo();
        r.step_until_session_tempo(97.0);
        assert_eq!(r.session_tempo(), 97.0);
        assert_eq!(r.fake.app_ticks(), 0, "a running callback makes every tick");
    });
}

#[test]
fn a_peer_s_tempo_plays_and_shows_while_the_project_s_own_stays() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        r.app.set_link_enabled(true, &r.ctx);
        r.fake.peer_joins(120.0);
        r.step();
        r.app.save.dirty = false;
        r.fake.peer_sets_tempo(141.0);
        r.step();
        assert_eq!(r.app.tempo_row.external_bpm, Some(141.0));
        assert_eq!(r.app.tempo_field_value(), 141.0);
        assert_eq!(r.app.played_bpm(), 141.0);
        assert_eq!(r.app.tempo_bpm, 120.0);
        assert!(!r.app.save.dirty, "the project is not marked changed");
    });
}

#[test]
fn starting_up_with_link_saved_on_keeps_the_session_s_tempo() {
    in_temp_settings(|| {
        let mut r = rig(130.0);
        r.fake.peer_joins(130.0);
        settings::save_link_enabled(true).unwrap();
        r.app.start_up_link(&r.ctx);
        r.step();
        assert!(r.app.link.on);
        assert_eq!(r.app.tempo_row.external_bpm, Some(130.0));
        assert_eq!(r.app.tempo_field_value(), 130.0);
        assert_eq!(r.fake.ticks().1, 0, "nothing was posted to the session");
    });
}

/// A project saved at 100 BPM.
fn project_at_100() -> TestDir {
    let dir = TestDir::new("slim_link_load");
    let mut app = SlimphonicApp::for_test();
    app.tempo_bpm = 100.0;
    app.save_project_as(dir.to_path_buf()).expect("saves");
    dir
}

#[test]
fn loading_a_project_with_peers_keeps_the_session_s_tempo_and_alone_posts_its_own() {
    in_temp_settings(|| {
        let dir = project_at_100();
        let mut r = rig(130.0);
        r.app.set_link_enabled(true, &r.ctx);
        r.fake.peer_joins(130.0);
        r.step();
        r.app.open_project(dir.to_path_buf()).expect("opens");
        r.step();
        assert_eq!(
            r.app.tempo_bpm, 100.0,
            "the project's tempo sits underneath"
        );
        assert_eq!(r.app.played_bpm(), 130.0);
        assert_eq!(r.fake.ticks().1, 0, "nothing was posted");

        let mut alone = rig(130.0);
        alone.app.set_link_enabled(true, &alone.ctx);
        alone.step();
        alone.app.open_project(dir.to_path_buf()).expect("opens");
        alone.step_until_session_tempo(100.0);
        assert_eq!(alone.session_tempo(), 100.0);
        assert_eq!(alone.app.tempo_row.external_bpm, None);
    });
}

#[test]
fn switching_link_on_and_off_alone_changes_nothing() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        let playhead = r.app.audio.as_ref().unwrap().playhead_beats();
        r.app.set_link_enabled(true, &r.ctx);
        r.step();
        r.step();
        assert_eq!(r.app.tempo_row.external_bpm, None);
        r.app.set_link_enabled(false, &r.ctx);
        r.step();
        r.step();
        assert!(!r.app.link.disabling, "the session was let go");
        assert_eq!(r.app.tempo_row.external_bpm, None);
        assert_eq!(r.app.tempo_bpm, 120.0);
        assert_eq!(r.app.audio.as_ref().unwrap().playhead_beats(), playhead);
        assert!(!settings::load_link_enabled());
    });
}

#[test]
fn link_and_follow_midi_clock_turn_each_other_off_with_a_status_line() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        r.app.midi_sync = MidiSync::new(MidiSyncSettings {
            mode: SyncMode::FollowClock,
            ..Default::default()
        });
        r.app.set_link_enabled(true, &r.ctx);
        assert!(r.app.link.on);
        assert_eq!(r.app.midi_sync.settings().mode, SyncMode::Internal);
        assert_eq!(
            r.status(),
            "Follow MIDI clock is off: Ableton Link sets the tempo."
        );

        r.app.link_yields_to_follow();
        assert!(!r.app.link.on);
        assert_eq!(
            r.status(),
            "Ableton Link is off: Follow MIDI clock sets the tempo."
        );
        assert!(!settings::load_link_enabled());

        r.app.set_link_enabled(true, &r.ctx);
        r.app
            .choose_midi_sync(SyncChoice::Follow(DeviceId::new("none:none 0")), &r.ctx);
        assert!(!r.app.link.on, "choosing Follow turns Link off");
    });
}

#[test]
fn the_tempo_row_is_disabled_while_link_is_on_and_enabled_after() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        r.frame();
        assert!(!r.app.tempo_from_outside());
        r.app.set_link_enabled(true, &r.ctx);
        r.step();
        assert!(r.app.tempo_from_outside());
        r.app.set_link_enabled(false, &r.ctx);
        r.step();
        assert!(!r.app.tempo_from_outside());
    });
}

#[test]
fn without_a_callback_the_gui_commits_the_tempo_itself() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        r.app.set_link_enabled(true, &r.ctx);
        r.app.set_start_tempo(97.0, false);
        r.frame();
        assert_eq!(
            r.fake.app_ticks(),
            0,
            "a quiet callback is not yet a stalled one"
        );
        // A stamp whose clock reads were far apart is dropped; the next frame pair carries it.
        for _ in 0..MAX_SETTLE_STEPS {
            r.app.ui_time += 0.3;
            r.frame();
            if r.app.audio.as_ref().unwrap().link().reading().is_some() {
                break;
            }
        }
        assert!(r.fake.app_ticks() > 0);
        assert_eq!(r.session_tempo(), 97.0);
    });
}

#[test]
fn an_export_holds_back_the_peer_s_tempo_and_every_request() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        r.app.set_link_enabled(true, &r.ctx);
        r.fake.peer_joins(120.0);
        r.step();
        let scratch = TestDir::new("slim_link_export");
        let progress = r
            .app
            .audio
            .as_mut()
            .unwrap()
            .begin_render(crate::audio::RenderJob {
                start_beats: 0.0,
                end_beats: 100_000.0,
                tail: crate::audio::TailMode::Cut,
                temp_dir: crate::audio::render_temp_dir(&scratch),
                master: true,
                stems: Vec::new(),
                stems_through_master: false,
                paced_by: None,
            })
            .expect("the render starts");
        let commits = r.fake.ticks().1;
        r.fake.peer_sets_tempo(141.0);
        r.app.set_start_tempo(97.0, false);
        r.app.ui_time += 0.3;
        r.frame();
        assert_eq!(r.app.tempo_row.external_bpm, Some(120.0), "not written");
        assert_eq!(r.fake.ticks().1, commits, "no request posted");
        assert_eq!(r.fake.app_ticks(), 0);
        progress.cancel();
    });
}

#[test]
fn a_listen_tells_link_peers_nothing_and_takes_nothing_from_them() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        r.app.link.start_stop_sync = true;
        r.app.set_link_enabled(true, &r.ctx);
        r.fake.peer_joins(120.0);
        r.step();
        let (commits, plays) = (r.fake.ticks().1, r.fake.play_commits());
        r.app.tracks_view.tool = crate::ui::widgets::EditTool::Listen;
        r.app
            .start_listening(crate::app_listen::ListenPress::song(4.0));
        assert!(r.app.tracks_view.listening.is_some());
        r.fake.peer_sets_tempo(141.0);
        r.fake.peer_sets_playing(true);
        r.app.set_start_tempo(97.0, false);
        r.app.ui_time += 0.3;
        r.step();
        assert_eq!(
            r.app.tempo_row.external_bpm,
            Some(120.0),
            "the peer's tempo not taken"
        );
        // No primary button is down: the end of the press, and its stop.
        r.app.update_listening(&r.ctx);
        assert!(r.app.tracks_view.listening.is_none() && !r.app.playing);
        r.step();
        assert_eq!(r.fake.ticks().1, commits, "no request posted");
        assert_eq!(r.fake.play_commits(), plays, "no start or stop announced");
        assert_eq!(r.fake.app_ticks(), 0);
    });
}

#[test]
fn undoing_another_song_step_with_peers_does_not_post_the_project_s_tempo() {
    in_temp_settings(|| {
        let mut r = rig(130.0);
        r.app.tempo_bpm = 100.0;
        r.app.set_link_enabled(true, &r.ctx);
        r.fake.peer_joins(130.0);
        r.step();
        let before = r.app.song_settings();
        r.app.time_sig_num = 3;
        r.app
            .push_song_step(crate::edit_history::GestureEdge::Instant, before);
        r.step();
        r.app.undo();
        r.step();
        assert_eq!(r.app.time_sig_num, 4);
        assert_eq!(r.fake.ticks().1, 0, "no tempo was posted");
        assert_eq!(r.session_tempo(), 130.0);
    });
}

/// A session that notes which thread dropped it.
struct Probe(FakeLink, Arc<Mutex<Option<ThreadId>>>);

impl Drop for Probe {
    fn drop(&mut self) {
        *self.1.lock().unwrap() = Some(std::thread::current().id());
    }
}

impl LinkSession for Probe {
    fn enable(&self, on: bool) -> Result<(), LinkError> {
        self.0.enable(on)
    }
    fn set_start_stop_sync(&self, on: bool) -> Result<(), LinkError> {
        self.0.set_start_stop_sync(on)
    }
    fn num_peers(&self) -> usize {
        self.0.num_peers()
    }
    fn audio_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        self.0.audio_tick(request)
    }
    fn app_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        self.0.app_tick(request)
    }
}

#[test]
fn quitting_destroys_the_session_on_the_gui_thread_after_the_stream_stops() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        let dropped_on = Arc::new(Mutex::new(None));
        let (fake, flag) = (r.fake.clone(), dropped_on.clone());
        r.app.link.factory = Box::new(move |_| Ok(Box::new(Probe(fake.clone(), flag.clone()))));
        r.app.set_link_enabled(true, &r.ctx);
        r.step();
        assert!(dropped_on.lock().unwrap().is_none());
        r.app.shut_down_link();
        assert!(!r.app.audio.as_ref().unwrap().has_stream());
        assert_eq!(
            *dropped_on.lock().unwrap(),
            Some(std::thread::current().id())
        );
    });
}

/// Link on (beside a peer at 140 BPM when `peer`), the project at 120, an offer to adopt `offered`.
fn rig_with_offer(peer: bool, offered: f32) -> Rig {
    let mut r = rig(120.0);
    r.app.set_link_enabled(true, &r.ctx);
    if peer {
        r.fake.peer_joins(140.0);
    }
    r.step();
    r.step();
    r.app.status.offer(
        "offer".into(),
        crate::app_state::StatusAction::AdoptTempo(offered),
    );
    r
}

#[test]
fn adopting_a_tempo_beside_peers_changes_the_project_and_posts_nothing_to_the_session() {
    in_temp_settings(|| {
        let mut r = rig_with_offer(true, 130.0);
        r.app
            .apply_status_action(crate::app_state::StatusAction::AdoptTempo(130.0));
        r.step();
        assert_eq!(r.app.tempo_bpm, 130.0);
        assert_eq!(r.session_tempo(), 140.0, "the peers keep their tempo");
    });
}

#[test]
fn adopting_a_tempo_alone_still_posts_it_to_the_session() {
    in_temp_settings(|| {
        let mut r = rig_with_offer(false, 130.0);
        r.app
            .apply_status_action(crate::app_state::StatusAction::AdoptTempo(130.0));
        r.step_until_session_tempo(130.0);
        assert_eq!(r.session_tempo(), 130.0);
    });
}

#[test]
fn a_session_that_cannot_be_made_leaves_link_off_with_one_warning() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        r.app.link.factory = Box::new(|_| Err(LinkError("no sockets")));
        r.app.set_link_enabled(true, &r.ctx);
        assert!(!r.app.link.on);
        assert!(r.status().contains("no sockets"), "{}", r.status());
        assert!(!settings::load_link_enabled());
        assert!(!r.app.tempo_from_outside());
    });
}

#[test]
fn the_menu_entry_and_the_bpm_marker_follow_link_and_its_peers() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        assert_eq!(r.app.link_view().menu_label, "Ableton Link: Disabled");
        r.app.set_link_enabled(true, &r.ctx);
        r.step();
        assert_eq!(
            r.app.link_view().menu_label,
            "Ableton Link: Enabled (no peers)"
        );
        assert_eq!(r.app.link_view().marker.as_deref(), Some("0"));
        r.fake.peer_joins(120.0);
        r.step();
        r.step();
        assert_eq!(
            r.app.link_view().menu_label,
            "Ableton Link: Enabled (1 peer)"
        );
        assert_eq!(r.app.link_view().marker.as_deref(), Some("1"));
        r.app.set_link_enabled(false, &r.ctx);
        assert_eq!(r.app.link_view().menu_label, "Ableton Link: Disabled");
    });
}

#[test]
fn the_no_peers_hint_comes_after_ten_seconds_alone_and_goes_with_a_peer() {
    in_temp_settings(|| {
        let mut r = rig(120.0);
        r.app.set_link_enabled(true, &r.ctx);
        r.step();
        let tip = |r: &Rig| r.app.link_view().tooltip.unwrap();
        assert!(!tip(&r).contains("UDP port"));
        r.app.ui_time += 10.5;
        r.step();
        assert!(tip(&r).contains("UDP port"));
        r.fake.peer_joins(120.0);
        r.step();
        r.step();
        assert!(!tip(&r).contains("UDP port"));
    });
}
