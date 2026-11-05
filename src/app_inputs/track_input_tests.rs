//! A Recording track taking its input from a rope (`audio_input::track_feed`): the whole app on
//! the fake backend. A source track plays an impulse at song frame 0 through a plugin that
//! delays it by `LATENCY` frames, so the audio reaches the Recording track that late and the
//! take must put it back on its beat.

use eframe::egui;

use super::*;
use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::{InstrumentKind, RouteTarget};

const RATE: u32 = 48_000;
const BLOCK: usize = 256;
/// The source plugin's reported (and real) delay, in frames.
const LATENCY: u32 = 64;

/// An impulse of 1.0 at song frame 0.
struct SongStartImpulse;
impl crate::instrument::Instrument for SongStartImpulse {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        transport: &crate::instrument::TransportInfo,
    ) {
        if transport.playing && transport.playhead_samples == 0 {
            output[0] += gain_l;
            output[1.min(out_channels - 1)] += gain_r;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A pure delay, as a plugin with that much latency would be.
struct Delay {
    history: std::collections::VecDeque<f32>,
}
impl crate::effects::Effect for Delay {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        for s in buffer.iter_mut() {
            self.history.push_back(*s);
            *s = self.history.pop_front().unwrap_or(0.0);
        }
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Removes the project folder a test saved into.
struct TempDir(std::path::PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Rig {
    app: SlimphonicApp,
    driver: FakeDriver,
    tag: String,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let (backend, driver) = FakeBackend::new((RATE, RATE));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        Self {
            app,
            driver,
            tag: format!("{tag} {}", std::process::id()),
        }
    }

    /// A track playing the impulse behind `latency` frames of delay; returns its id.
    fn source(&mut self, name: &str, latency: u32) -> u64 {
        let idx = self.app.add_track_with_name(format!("{name} {}", self.tag));
        let handle = self.app.tracks[idx].track.clone();
        handle.set_instrument(Some(Box::new(SongStartImpulse)));
        if latency > 0 {
            let slot = crate::effects::EffectSlot::new(
                "Delay".to_string(),
                crate::plugin_source::PluginSource::Ladspa {
                    path: std::path::PathBuf::new(),
                    index: 0,
                },
                Vec::new(),
                Box::new(Delay {
                    history: std::iter::repeat_n(0.0, 2 * latency as usize).collect(),
                }),
                None,
            );
            slot.latency
                .store(latency, std::sync::atomic::Ordering::Relaxed);
            handle.effects.edit(|slots| slots.push(slot));
        }
        self.app.tracks[idx].id
    }

    /// A Recording track (a unique name: takes are files in the temp dir); returns its index.
    fn recording(&mut self) -> usize {
        let idx = self.app.add_track(InstrumentKind::Recording);
        self.app.tracks[idx].name = format!("Rec {} {idx}", self.tag);
        idx
    }

    fn index_of(&self, id: u64) -> usize {
        self.app.tracks.iter().position(|t| t.id == id).unwrap()
    }

    /// A rope from `source` into the Recording track at `idx`, bound as its input.
    fn bind(&mut self, idx: usize, source: u64, channels: InputChannels) {
        let target = RouteTarget::Track(self.app.tracks[idx].id);
        assert!(self.app.connect_route(source, target, 100.0));
        self.app.connect_track_source(idx, source, channels);
        self.app.sync_routes_to_engine();
    }

    fn advance(&mut self, blocks: usize) {
        for _ in 0..blocks {
            assert!(self.driver.pump(BLOCK));
            self.app.update_recording();
        }
    }

    /// Record button on, Play, `blocks` of audio, Stop, until every take is placed.
    fn record(&mut self, blocks: usize) {
        self.advance(4);
        self.app.recording = true;
        self.app.toggle_playback();
        self.app.update_recording();
        self.advance(blocks);
        self.app.toggle_playback();
        for _ in 0..2500 {
            self.advance(1);
            if self.app.takes.active_takes.is_empty() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("the take never completed");
    }

    /// The placed take on track `idx`: its clip and its samples (removing the file).
    fn take(&self, idx: usize) -> (SampleClipInstance, Vec<f32>) {
        let track = &self.app.tracks[idx];
        assert_eq!(track.sample_instances.len(), 1, "one take placed");
        let instance = track.sample_instances[0].clone();
        let clip = self
            .app
            .sample_library
            .iter()
            .find(|c| c.id == instance.sample_id)
            .unwrap();
        let bytes = std::fs::read(&clip.path).unwrap();
        let _ = std::fs::remove_file(&clip.path);
        let samples = bytes[wav_writer::WAV_HEADER_LEN as usize..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        (instance, samples)
    }
}

#[test]
fn a_routed_take_lands_on_the_beat_its_audio_belongs_to() {
    let mut rig = Rig::new("on the beat");
    let source = rig.source("Source", LATENCY);
    let rec = rig.recording();
    rig.bind(rec, source, InputChannels::Stereo(0, 1));
    rig.record(40);

    let stamps = rig.app.audio.as_ref().unwrap().transport_stamps();
    let (clip, samples) = rig.take(rec);
    let frames = samples.len() / 2;
    // The take starts where the song does and runs the routing's delay past its stop, so the
    // song's last sound is in it too.
    assert_eq!(
        frames as u64,
        stamps.play_stop_frame - stamps.play_start_frame + u64::from(LATENCY)
    );
    let loudest = samples
        .chunks(2)
        .position(|f| f[0].abs() > 0.1)
        .expect("the impulse is in the take");
    assert_eq!(loudest as u32, LATENCY, "the audio arrived that late");
    // The clip skips exactly those frames: its first audible frame is on the punch beat.
    assert_eq!(clip.placement.start_beat, 0.0);
    let map = rig.app.song_map();
    let skipped = take_writer::frames_to_local_beats(u64::from(LATENCY), RATE, 0.0, &map);
    assert_eq!(clip.placement.trim_start, skipped);
    let visible =
        take_writer::frames_to_local_beats(frames as u64 - u64::from(LATENCY), RATE, 0.0, &map);
    assert_eq!(
        clip.placement.length,
        crate::clip_placement::PlacementLength::Pinned(visible)
    );
}

#[test]
fn erasing_the_rope_clears_the_input_and_undo_restores_both() {
    let mut rig = Rig::new("erase");
    let source = rig.source("Source", 0);
    let rec = rig.recording();
    rig.bind(rec, source, InputChannels::Mono(0));
    let target = RouteTarget::Track(rig.app.tracks[rec].id);
    assert_eq!(
        rig.app.tracks[rec]
            .audio_input
            .as_ref()
            .and_then(|b| b.source_track_id()),
        Some(source)
    );
    assert!(rig.app.tracks[rec].track.input_capture().is_some());

    rig.app.push_app_undo();
    assert!(rig.app.remove_route(source, target));
    rig.app.update_recording();
    assert!(
        rig.app.tracks[rec].audio_input.is_none(),
        "the rope was the route"
    );
    assert!(rig.app.tracks[rec].track.input_capture().is_none());

    rig.app.undo();
    rig.app.update_recording();
    assert!(rig.app.routes_between(source, target), "the rope is back");
    let track = &rig.app.tracks[rec];
    assert_eq!(
        track.audio_input.as_ref().and_then(|b| b.source_track_id()),
        Some(source),
        "and the input with it"
    );
    assert!(track.track.input_capture().is_some());
}

#[test]
fn deleting_the_source_track_clears_the_input() {
    let mut rig = Rig::new("delete source");
    let source = rig.source("Source", 0);
    let rec = rig.recording();
    rig.bind(rec, source, InputChannels::Stereo(0, 1));
    let source_idx = rig.index_of(source);
    rig.app.remove_track(source_idx);
    for _ in 0..4 {
        rig.app.update_recording();
        if rig.app.tracks.iter().all(|t| t.id != source) {
            break;
        }
    }
    let rec = rig
        .app
        .tracks
        .iter()
        .position(|t| t.kind == crate::TrackKind::Recording)
        .unwrap();
    assert!(rig.app.tracks[rec].audio_input.is_none());
    assert!(rig.app.tracks[rec].track.input_capture().is_none());
    rig.app.update_recording();
    assert!(
        rig.app
            .status_message
            .as_deref()
            .unwrap_or_default()
            .contains("input cleared"),
        "{:?}",
        rig.app.status_message
    );
}

#[test]
fn a_track_input_round_trips_through_the_project_file_and_a_missing_source_is_a_load_warning() {
    let mut rig = Rig::new("project");
    let source = rig.source("Source", 0);
    let rec = rig.recording();
    rig.bind(rec, source, InputChannels::Mono(0));
    let dir = TempDir(std::env::temp_dir().join(format!(
        "slimphonic-track-input-{}",
        rig.tag.replace(' ', "-")
    )));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();
    rig.app.save_project_as(dir.0.clone()).unwrap();

    let reopen = |dir: &std::path::Path| {
        let (backend, driver) = FakeBackend::new((RATE, RATE));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        app.open_project(dir.to_path_buf()).unwrap();
        (app, driver)
    };
    let (app, _driver) = reopen(&dir.0);
    let loaded_rec = app
        .tracks
        .iter()
        .find(|t| t.kind == crate::TrackKind::Recording)
        .unwrap();
    let binding = loaded_rec
        .audio_input
        .as_ref()
        .expect("the input came back");
    let loaded_source = app
        .tracks
        .iter()
        .find(|t| t.name.starts_with("Source"))
        .unwrap();
    assert_eq!(binding.source_track_id(), Some(loaded_source.id));
    assert_eq!(binding.channels, InputChannels::Mono(0));
    assert!(loaded_rec.track.input_capture().is_some(), "and its feed");
    drop(app);

    // A hand-edited file whose source track does not exist.
    let file = dir.0.join("project.json");
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    for track in json["tracks"].as_array_mut().unwrap() {
        if track["audio_input"]["kind"] == "Track" {
            track["audio_input"]["source_track_id"] = 9999.into();
        }
    }
    std::fs::write(&file, serde_json::to_vec(&json).unwrap()).unwrap();
    let (app, _driver) = reopen(&dir.0);
    let loaded_rec = app
        .tracks
        .iter()
        .find(|t| t.kind == crate::TrackKind::Recording)
        .unwrap();
    assert!(loaded_rec.audio_input.is_none(), "cleared");
    let message = app.status_message.as_deref().unwrap_or_default();
    assert!(
        message.starts_with("Project loaded with issues:") && message.contains("9999"),
        "{message}"
    );
}

#[test]
fn connect_a_track_offers_no_track_downstream_of_the_recording_track() {
    let mut rig = Rig::new("offers");
    let roped = rig.source("Roped", 0);
    let free = rig.source("Free", 0);
    let downstream = rig.source("Downstream", 0);
    let rec = rig.recording();
    let rec_id = rig.app.tracks[rec].id;
    assert!(rig
        .app
        .connect_route(roped, RouteTarget::Track(rec_id), 100.0));
    assert!(rig
        .app
        .connect_route(rec_id, RouteTarget::Track(downstream), 100.0));
    let offers = rig.app.track_input_offers(rec);
    let ids = |list: &[(u64, String)]| list.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    assert_eq!(ids(&offers.roped), vec![roped]);
    assert_eq!(
        ids(&offers.connectable),
        vec![free],
        "not the track it feeds, nor itself"
    );
}

#[test]
fn connect_a_track_adds_a_unity_rope_and_binds_it_as_one_undo_step() {
    let mut rig = Rig::new("connect");
    let source = rig.source("Source", 0);
    let rec = rig.recording();
    let target = RouteTarget::Track(rig.app.tracks[rec].id);
    rig.app.connect_track_via_new_rope(rec, source);
    assert!(rig.app.routes_between(source, target));
    let edge_gain = rig.app.tracks[rig.index_of(source)]
        .route_targets
        .iter()
        .find(|e| e.target == target)
        .unwrap()
        .gain;
    assert_eq!(edge_gain, 100.0);
    let track = &rig.app.tracks[rec];
    assert_eq!(
        track.audio_input.as_ref().and_then(|b| b.source_track_id()),
        Some(source)
    );
    assert!(track.track.input_capture().is_some());

    rig.app.undo();
    assert!(
        !rig.app.routes_between(source, target),
        "one step takes the rope back"
    );
    assert!(rig.app.tracks[rec].audio_input.is_none(), "and the input");
}

#[test]
fn a_rope_drawn_into_a_recording_track_without_an_input_becomes_its_input_in_the_same_undo_step() {
    let mut rig = Rig::new("adopt");
    let source = rig.source("Source", 0);
    let rec = rig.recording();
    let target = RouteTarget::Track(rig.app.tracks[rec].id);
    rig.app.draw_rope(source, target, 100.0);
    assert!(rig.app.routes_between(source, target));
    let track = &rig.app.tracks[rec];
    assert_eq!(
        track.audio_input.as_ref().and_then(|b| b.source_track_id()),
        Some(source)
    );
    assert!(track.track.input_capture().is_some());

    rig.app.undo();
    assert!(!rig.app.routes_between(source, target));
    assert!(
        rig.app.tracks[rec].audio_input.is_none(),
        "one step takes both back"
    );
}

#[test]
fn a_rope_into_a_recording_track_that_has_an_input_or_a_sidechain_rope_leaves_the_input_alone() {
    let mut rig = Rig::new("keep");
    let first = rig.source("First", 0);
    let second = rig.source("Second", 0);
    let rec = rig.recording();
    let target = RouteTarget::Track(rig.app.tracks[rec].id);
    rig.app.draw_rope(first, target, 0.0);
    assert!(
        rig.app.tracks[rec].audio_input.is_none(),
        "a sidechain rope (gain 0) is no recording source"
    );
    rig.app.draw_rope(second, target, 100.0);
    rig.app.draw_rope(first, target, 100.0);
    assert_eq!(
        rig.app.tracks[rec]
            .audio_input
            .as_ref()
            .and_then(|b| b.source_track_id()),
        Some(second),
        "the first rope with a level became the input; later ropes only mix in"
    );
}
