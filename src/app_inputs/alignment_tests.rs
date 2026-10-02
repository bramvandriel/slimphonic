//! The acceptance bar for frame-stamped takes on per-device captures
//! (`plans/20260927.JackAndRecordingRobustness.md` S1+S2): the whole
//! app, its engine on the fake backend and its inputs on scripted capture
//! devices, both clocks under the test's control. Every input sample is
//! its own frame number on its device (a ramp), so a take shows exactly
//! which frames it holds.
//!
//! The scripted timing: output frame `F` is heard at `F/rate +
//! OUT_LATENCY`; a device's input frame `I` is captured at `I/rate +
//! in_frame0`. What the performer heard at song position `S`, the input
//! captured at that same instant, so a take placed at `S` must hold
//! input frame `F(S) + (OUT_LATENCY - in_frame0) * rate` there.

use std::sync::Arc;

use eframe::egui;

use super::take_tests::update_until_no_take;
use super::*;
use crate::audio_backend::fake::{FakeBackend, FakeDriver, FakeInputBackend};
use crate::audio_backend::frames_to_ns;
use crate::take_timing::TransportStamps;

const RATE: u32 = 48_000;
/// Output block, and the capture devices' (deliberately different, so
/// stops fall mid-block).
const OUT_BLOCK: usize = 256;
const IN_BLOCK: usize = 480;
const OUT_LATENCY_NS: i64 = 7_000_000;

/// One scripted capture device.
struct Device {
    id: &'static str,
    channels: usize,
    /// When its input frame 0 was captured.
    frame0_ns: i64,
    /// Reported capture latency of every block.
    latency_ns: u64,
    /// Frames delivered so far.
    captured: u64,
}

impl Device {
    /// The frames between output and input for this device, worked out
    /// from the script, not from the code under test.
    fn expected_delta(&self) -> i64 {
        (OUT_LATENCY_NS - self.frame0_ns) * RATE as i64 / 1_000_000_000
    }
}

struct Rig {
    app: SlimphonicApp,
    driver: FakeDriver,
    inputs: Arc<FakeInputBackend>,
    devices: Vec<Device>,
    out_frames: u64,
    tag: String,
}

impl Rig {
    /// The app on a fake engine with `devices` as its inputs.
    fn new(tag: &str, devices: Vec<Device>) -> Self {
        let specs: Vec<(&str, u8)> = devices.iter().map(|d| (d.id, d.channels as u8)).collect();
        let inputs = FakeInputBackend::new(&specs);
        let (backend, driver) = FakeBackend::with_capture_inputs((RATE, RATE), inputs.clone());
        driver.set_output_latency_ns(OUT_LATENCY_NS as u64);
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let mut rig = Self {
            app,
            driver,
            inputs,
            devices,
            out_frames: 0,
            tag: format!("{tag} {}", std::process::id()),
        };
        // Both clocks running before anything records.
        rig.advance(8);
        rig
    }

    /// A Recording track on `device`'s `channel`, connected (through the
    /// app's connect worker) and armed with the DAW.
    fn add_track(&mut self, device: &str, channel: u8) -> u64 {
        let idx = self.app.add_track(crate::InstrumentKind::Recording);
        let source = self.inputs.source(device);
        self.app
            .connect_track_input(idx, &source, "In", InputChannels::Mono(channel));
        // A unique name: takes are files in the temp dir.
        let name = format!("Align {} {idx}", self.tag);
        self.app.tracks[idx].name = name;
        let id = self.app.tracks[idx].id;
        for _ in 0..2500 {
            self.app.poll_pending_input_connects();
            if self.app.tracks[idx].track.input_capture().is_some() {
                return id;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the input never connected");
    }

    fn engine(&self) -> &crate::audio::AudioEngine {
        self.app.audio.as_ref().unwrap()
    }

    fn stamps(&self) -> TransportStamps {
        self.engine().transport_stamps()
    }

    /// `blocks` output blocks, each followed by every capture block its
    /// device has read by then, and one `update_recording` (a GUI frame).
    fn advance(&mut self, blocks: usize) {
        for _ in 0..blocks {
            assert!(self.driver.pump(OUT_BLOCK));
            self.out_frames += OUT_BLOCK as u64;
            let now = frames_to_ns(self.out_frames, RATE);
            for device in &mut self.devices {
                loop {
                    let end = device.captured + IN_BLOCK as u64;
                    let read_done =
                        device.frame0_ns + frames_to_ns(end, RATE) + device.latency_ns as i64;
                    if read_done > now {
                        break;
                    }
                    // Frame `k` of every channel reads `k + 1`.
                    let raw: Vec<f32> = (device.captured..end)
                        .flat_map(|k| std::iter::repeat_n((k + 1) as f32, device.channels))
                        .collect();
                    self.inputs
                        .pump(device.id, &raw, read_done as u64, device.latency_ns);
                    device.captured = end;
                }
            }
            self.app.update_recording();
        }
    }

    /// Record button on, then Play: every armed track starts a take.
    fn record_from_stopped(&mut self) {
        self.app.recording = true;
        self.app.toggle_playback();
        self.app.update_recording();
    }

    /// Stop, then run until every take is placed.
    fn stop(&mut self) {
        self.app.toggle_playback();
        for _ in 0..2500 {
            self.advance(1);
            if self.app.active_takes.is_empty() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        update_until_no_take(&mut self.app);
    }

    /// The placed take on `track_id`: its start in beats and its samples
    /// (removing the file).
    fn take(&self, track_id: u64) -> (f32, Vec<f32>) {
        let track = self.app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1, "one take placed");
        let instance = &track.sample_instances[0];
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
        (instance.placement.start_beat, samples)
    }

    fn device(&self, id: &str) -> &Device {
        self.devices.iter().find(|d| d.id == id).unwrap()
    }
}

fn m4() -> Device {
    Device {
        id: "m4",
        channels: 4,
        frame0_ns: 2_000_000,
        latency_ns: 4_000_000,
        captured: 0,
    }
}

fn mic() -> Device {
    Device {
        id: "mic",
        channels: 2,
        frame0_ns: 500_000,
        latency_ns: 10_000_000,
        captured: 0,
    }
}

/// The input frame (as the ramp's value, frame + 1) that output frame
/// `out_frame` lines up with on `device`.
fn ramp_at(device: &Device, out_frame: u64) -> f32 {
    (out_frame as i64 + device.expected_delta() + 1) as f32
}

/// The band case: tracks on one interface armed together start and stop
/// on the same input frame, so their takes are sample-identical, and
/// each is placed where its audio was heard, exactly.
#[test]
fn tracks_on_one_device_record_sample_identical_takes_placed_exactly() {
    let mut rig = Rig::new("one device", vec![m4()]);
    let tracks: Vec<u64> = (0..3).map(|ch| rig.add_track("m4", ch)).collect();
    assert_eq!(rig.inputs.devices_opened(), 1, "one capture for the device");
    rig.advance(4);

    rig.record_from_stopped();
    rig.advance(60);
    rig.stop();
    let stamps = rig.stamps();
    let (start, stop) = (stamps.play_start_frame, stamps.play_stop_frame);
    let device = rig.device("m4");
    let stop_input = (stop as i64 + device.expected_delta()) as u64;
    assert_ne!(stop_input % IN_BLOCK as u64, 0, "the stop falls mid-block");

    let takes: Vec<(f32, Vec<f32>)> = tracks.iter().map(|&id| rig.take(id)).collect();
    for (start_beat, samples) in &takes {
        assert_eq!(*start_beat, 0.0, "placed where playback started");
        assert_eq!(
            samples.len() as u64,
            stop - start,
            "exactly the frames played"
        );
        assert_eq!(samples[0], ramp_at(device, start));
        assert!(
            samples
                .iter()
                .enumerate()
                .all(|(k, &s)| s == ramp_at(device, start + k as u64)),
            "song position k holds what was captured while k was heard"
        );
        assert_eq!(*samples, takes[0].1, "sample-identical across tracks");
    }
}

/// Two devices: each take is resolved from its own device's stamps, so
/// both line up with the song although the devices' clocks differ.
#[test]
fn takes_on_two_devices_each_line_up_with_the_song() {
    let mut rig = Rig::new("two devices", vec![m4(), mic()]);
    let on_m4 = rig.add_track("m4", 1);
    let on_mic = rig.add_track("mic", 0);
    assert_eq!(rig.inputs.devices_opened(), 2);
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(40);
    rig.stop();
    let stamps = rig.stamps();
    for (track, device) in [(on_m4, "m4"), (on_mic, "mic")] {
        let device = rig.device(device);
        let (start_beat, samples) = rig.take(track);
        assert_eq!(start_beat, 0.0);
        assert_eq!(
            samples.len() as u64,
            stamps.play_stop_frame - stamps.play_start_frame
        );
        assert!(samples
            .iter()
            .enumerate()
            .all(|(k, &s)| s == ramp_at(device, stamps.play_start_frame + k as u64)));
    }
    assert_ne!(
        rig.device("m4").expected_delta(),
        rig.device("mic").expected_delta(),
        "the devices really are apart"
    );
}

/// A punch-in while the song already plays starts at the latest block,
/// placed at that block's song position, on the frame heard there.
#[test]
fn a_take_started_while_playing_starts_at_the_latest_block() {
    let mut rig = Rig::new("punch in", vec![m4()]);
    let track = rig.add_track("m4", 0);
    rig.app.toggle_playback();
    rig.advance(30);
    let before = rig.stamps();
    rig.app.recording = true;
    rig.app.update_recording();
    rig.advance(20);
    rig.stop();
    let (start_beat, samples) = rig.take(track);
    let song = before.latest_song_sample;
    assert!(song > 0);
    assert_eq!(
        start_beat,
        crate::take_timing::song_samples_to_beats(song, RATE, rig.app.tempo_bpm)
    );
    let device = rig.device("m4");
    assert_eq!(samples[0], ramp_at(device, before.latest_frame));
    assert_eq!(
        samples.len() as u64,
        rig.stamps().play_stop_frame - before.latest_frame
    );
}

/// A take runs on through a loop wrap: the input keeps its own clock,
/// the song jumps back, the take neither stops nor skips.
#[test]
fn a_take_never_stops_or_skips_at_a_loop_wrap() {
    let mut rig = Rig::new("loop", vec![m4()]);
    let track = rig.add_track("m4", 2);
    rig.engine().set_loop_length_beats(1.0); // 24000 frames at 120 bpm
    rig.record_from_stopped();
    rig.advance(150); // 38400 frames: past the wrap
    assert!(
        rig.stamps().latest_song_sample < 24_000,
        "the song wrapped meanwhile"
    );
    assert_eq!(rig.app.active_takes.len(), 1, "still recording");
    rig.stop();
    let stamps = rig.stamps();
    let (start_beat, samples) = rig.take(track);
    assert_eq!(start_beat, 0.0);
    let device = rig.device("m4");
    assert_eq!(
        samples.len() as u64,
        stamps.play_stop_frame - stamps.play_start_frame
    );
    assert!(samples
        .iter()
        .enumerate()
        .all(|(k, &s)| s == ramp_at(device, stamps.play_start_frame + k as u64)));
}
