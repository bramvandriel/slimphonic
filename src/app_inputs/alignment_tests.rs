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
//!
//! A drifting device (`ppm`, S7) captures frame `I` at `I/(rate * (1 +
//! ppm)) + in_frame0` instead, and records a sine of the wall-clock time
//! rather than a ramp, so a take shows at any point how far its audio
//! sits from where it was heard.

use std::sync::Arc;

use eframe::egui;
use test_tmp::TestDir;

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
    /// How much faster than nominal its clock runs.
    ppm: f64,
    /// Records a sine of this frequency, of the capture's wall-clock
    /// time, instead of the ramp.
    sine_hz: Option<f64>,
    /// How its reads come back, like libpulse on PipeWire; `None`: every
    /// read exactly `latency_ns` after its last frame, reporting exactly
    /// that.
    reads: Option<ReadScript>,
    /// `Some(input latency in frames)`: delivered inside the output callback on the output's
    /// frame clock (JACK's kind), its input frame k = the output frame it arrives in; the
    /// wall-clock fields above are unused.
    output_clock: Option<u32>,
    /// Records silence with a single 1.0 at this input frame instead of the ramp.
    impulse: Option<u64>,
    /// Records a click train on the project grid, as the phase lock's trim leaves it.
    clicks: Option<ClickTrain>,
}

/// Clicks every `period` project frames, which the song reaches `trim` faster than the
/// output clock runs, in force from each step's output frame on; project frame 0 is the
/// first step's.
#[derive(Clone)]
struct ClickTrain {
    period: u64,
    steps: Vec<(u64, f64)>,
}

impl ClickTrain {
    /// The song frame at output frame `w`, worked out from the steps directly.
    fn project_at(&self, w: f64) -> f64 {
        let start = self.steps[0].0 as f64;
        let gained: f64 = self
            .steps
            .iter()
            .enumerate()
            .map(|(i, &(at, trim))| {
                let end = self.steps.get(i + 1).map_or(f64::MAX, |next| next.0 as f64);
                trim * (w.min(end) - at as f64).max(0.0)
            })
            .sum();
        w - start + gained
    }

    /// Whether a grid line falls in the output frame `w`.
    fn click_at(&self, w: i64) -> bool {
        let line = |at: f64| (self.project_at(at) / self.period as f64).floor();
        line(w as f64 + 0.5) > line(w as f64 - 0.5)
    }
}

/// Reads as measured live (`clock_drift::CaptureLatency`'s doc): late
/// against `latency_ns` by a sawtooth of `SAWTOOTH_STEPS` steps of
/// `SAWTOOTH_STEP_NS` (the server's quantum against the reads' blocks),
/// which the reported latency follows, plus a slow zero-mean sawtooth
/// wander of the reported latency alone.
#[derive(Clone, Copy)]
struct ReadScript {
    wander_period_s: f64,
    wander_ns: f64,
}

const SAWTOOTH_STEPS: u64 = 7;
const SAWTOOTH_STEP_NS: i64 = 700_000;

impl ReadScript {
    /// The `block`th read's lateness, and the error its reported latency
    /// has at wall time `ns`.
    fn lateness_ns(block: u64) -> i64 {
        (block % SAWTOOTH_STEPS) as i64 * SAWTOOTH_STEP_NS
    }

    fn wander_at(&self, ns: f64) -> f64 {
        let phase = (ns * 1e-9 / self.wander_period_s).fract();
        self.wander_ns * (2.0 * phase - 1.0)
    }
}

impl Device {
    /// The frames between output and input for this device, worked out
    /// from the script, not from the code under test.
    fn expected_delta(&self) -> i64 {
        (OUT_LATENCY_NS - self.frame0_ns) * RATE as i64 / 1_000_000_000
    }

    /// When input frame `frame` was captured, in ns.
    fn capture_ns(&self, frame: u64, rate: u32) -> f64 {
        self.frame0_ns as f64 + frame as f64 * 1e9 / (rate as f64 * (1.0 + self.ppm * 1e-6))
    }

    /// What it records at frame `frame`.
    fn sample(&self, frame: u64, rate: u32) -> f32 {
        if let Some(train) = &self.clicks {
            let delta = (OUT_LATENCY_NS - self.frame0_ns) * rate as i64 / 1_000_000_000;
            return f32::from(train.click_at(frame as i64 - delta));
        }
        if let Some(at) = self.impulse {
            return if frame == at { 1.0 } else { 0.0 };
        }
        match self.sine_hz {
            Some(hz) => sine_at(hz, self.capture_ns(frame, rate)),
            None => (frame + 1) as f32,
        }
    }
}

/// The recorded sine at wall-clock time `ns`.
fn sine_at(hz: f64, ns: f64) -> f32 {
    (2.0 * std::f64::consts::PI * hz * (ns * 1e-9)).sin() as f32
}

struct Rig {
    app: SlimphonicApp,
    driver: FakeDriver,
    inputs: Arc<FakeInputBackend>,
    devices: Vec<Device>,
    out_frames: u64,
    rate: u32,
    out_block: usize,
    tag: String,
}

impl Drop for Rig {
    fn drop(&mut self) {
        for clip in &self.app.sample_library {
            let _ = std::fs::remove_file(&clip.path);
            // A split take's original lies beside its parts, named by no clip.
            let siblings = clip
                .path
                .parent()
                .and_then(|dir| std::fs::read_dir(dir).ok());
            for file in siblings.into_iter().flatten().flatten() {
                if file.file_name().to_string_lossy().contains(&self.tag) {
                    let _ = std::fs::remove_file(file.path());
                }
            }
        }
    }
}

impl Rig {
    /// The app on a fake engine with `devices` as its inputs.
    fn new(tag: &str, devices: Vec<Device>) -> Self {
        Self::with_rate(tag, devices, RATE, OUT_BLOCK)
    }

    /// `new` at `rate`, pumping output blocks of `out_block`.
    fn with_rate(tag: &str, devices: Vec<Device>, rate: u32, out_block: usize) -> Self {
        let specs: Vec<(&str, u8)> = devices.iter().map(|d| (d.id, d.channels as u8)).collect();
        let inputs = FakeInputBackend::new(&specs);
        let (backend, driver) = FakeBackend::with_capture_inputs((rate, rate), inputs.clone());
        Self::on_backend(
            tag,
            devices,
            rate,
            out_block,
            Box::new(backend),
            driver,
            inputs,
        )
    }

    /// The rig on an engine over `backend`, whose driver is `driver` and whose (first)
    /// inputs are `inputs`.
    fn on_backend(
        tag: &str,
        devices: Vec<Device>,
        rate: u32,
        out_block: usize,
        backend: Box<dyn crate::audio_backend::AudioBackend>,
        driver: FakeDriver,
        inputs: Arc<FakeInputBackend>,
    ) -> Self {
        driver.set_output_latency_ns(OUT_LATENCY_NS as u64);
        for device in &devices {
            if let Some(latency) = device.output_clock {
                inputs.set_output_clock(device.id, latency);
            }
        }
        let engine = crate::audio::AudioEngine::with_backend(backend).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        // These tests time the take itself; a count-in would delay it.
        app.count_in.on_record = false;
        let mut rig = Self {
            app,
            driver,
            inputs,
            devices,
            out_frames: 0,
            rate,
            out_block,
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
        let rate = self.rate;
        for _ in 0..blocks {
            assert!(self.driver.pump(self.out_block));
            self.out_frames += self.out_block as u64;
            let now = frames_to_ns(self.out_frames, rate);
            for device in &mut self.devices {
                if device.output_clock.is_some() {
                    // This block's input arrives with its output block.
                    let first = device.captured;
                    let end = self.out_frames;
                    let raw: Vec<f32> = (first..end)
                        .flat_map(|k| std::iter::repeat_n(device.sample(k, rate), device.channels))
                        .collect();
                    self.inputs.pump_on_output_clock(device.id, &raw, first);
                    device.captured = end;
                    continue;
                }
                loop {
                    let end = device.captured + IN_BLOCK as u64;
                    let on_time = device.capture_ns(end, rate) as i64 + device.latency_ns as i64;
                    let (read_done, reported) = match device.reads {
                        None => (on_time, device.latency_ns),
                        Some(script) => {
                            let late = ReadScript::lateness_ns(end / IN_BLOCK as u64);
                            let wander = script.wander_at(on_time as f64).round() as i64;
                            let read = on_time + late;
                            (read, (device.latency_ns as i64 + late + wander) as u64)
                        }
                    };
                    if read_done > now {
                        break;
                    }
                    let raw: Vec<f32> = (device.captured..end)
                        .flat_map(|k| std::iter::repeat_n(device.sample(k, rate), device.channels))
                        .collect();
                    self.inputs
                        .pump(device.id, &raw, read_done as u64, reported);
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
            if self.app.takes.active_takes.is_empty() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        update_until_no_take(&mut self.app);
    }

    /// `stop` for long takes, whose writers may take a while to finish
    /// (a drift correction resamples the whole file). Returns each take's
    /// drift correction, by track id.
    fn stop_and_wait(
        &mut self,
        limit: std::time::Duration,
    ) -> std::collections::HashMap<u64, Option<f64>> {
        self.app.toggle_playback();
        let deadline = std::time::Instant::now() + limit;
        let mut corrections = std::collections::HashMap::new();
        while !self.app.takes.active_takes.is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "the takes never completed"
            );
            for (id, take) in &self.app.takes.active_takes {
                corrections.insert(*id, take.drift_ppm);
            }
            self.advance(1);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        corrections
    }

    /// The placed take on `track_id`: its start in beats and its samples. Takes of identical
    /// audio are one file (named by content); the rig's `Drop` removes the files.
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
        let samples = bytes[wav_writer::WAV_HEADER_LEN as usize..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        (instance.placement.start_beat, samples)
    }

    /// The clips on `track_id` in lane order (the last is on top): start beat, samples in the
    /// file and file name.
    fn placed(&self, track_id: u64) -> Vec<(f32, u64, String)> {
        let track = self.app.tracks.iter().find(|t| t.id == track_id).unwrap();
        track
            .sample_instances
            .iter()
            .map(|instance| {
                let clip = (self.app.sample_library.iter())
                    .find(|c| c.id == instance.sample_id)
                    .unwrap();
                let bytes = std::fs::metadata(&clip.path).unwrap().len();
                let samples = (bytes - wav_writer::WAV_HEADER_LEN) / 4;
                let name = clip
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                (instance.placement.start_beat, samples, name)
            })
            .collect()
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
        ppm: 0.0,
        sine_hz: None,
        reads: None,
        output_clock: None,
        impulse: None,
        clicks: None,
    }
}

fn mic() -> Device {
    Device {
        id: "mic",
        channels: 2,
        frame0_ns: 500_000,
        latency_ns: 10_000_000,
        captured: 0,
        ppm: 0.0,
        sine_hz: None,
        reads: None,
        output_clock: None,
        impulse: None,
        clicks: None,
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
    let (start, stop) = (heard_start(&stamps), heard_stop(&stamps));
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
            heard_stop(&stamps) - heard_start(&stamps)
        );
        assert!(samples
            .iter()
            .enumerate()
            .all(|(k, &s)| s == ramp_at(device, heard_start(&stamps) + k as u64)));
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
    assert!(before.latest_song_sample > 0);
    assert_eq!(start_beat, before.latest_song_beat as f32);
    let device = rig.device("m4");
    assert_eq!(
        samples[0],
        ramp_at(device, before.latest_frame + before.latest_lateness)
    );
    assert_eq!(
        samples.len() as u64,
        heard_stop(&rig.stamps()) - before.latest_frame - before.latest_lateness
    );
}

/// While a take runs the song doesn't loop: the transport plays on past
/// the song end, and the take neither stops nor skips.
#[test]
fn a_take_runs_on_past_the_song_end() {
    let mut rig = Rig::new("loop", vec![m4()]);
    let track = rig.add_track("m4", 2);
    rig.engine().set_song_end_beats(1.0); // 24000 frames at 120 bpm
    rig.record_from_stopped();
    rig.advance(150); // 38400 frames: past the song end
    assert!(
        rig.stamps().latest_song_sample > 24_000,
        "the song ran on past its end"
    );
    assert_eq!(rig.app.takes.active_takes.len(), 1, "still recording");
    rig.stop();
    let stamps = rig.stamps();
    let (start_beat, samples) = rig.take(track);
    assert_eq!(start_beat, 0.0);
    let device = rig.device("m4");
    assert_eq!(
        samples.len() as u64,
        heard_stop(&stamps) - heard_start(&stamps)
    );
    assert!(samples
        .iter()
        .enumerate()
        .all(|(k, &s)| s == ramp_at(device, heard_start(&stamps) + k as u64)));
}

/// How many samples `take` (starting at output frame `first_out`) lags
/// what was heard, over the second of take from `at`: the sine's phase
/// against the phase it had when each frame was heard.
fn lag_at(take: &[f32], at: usize, first_out: u64, hz: f64, rate: u32) -> f64 {
    let w = 2.0 * std::f64::consts::PI * hz / rate as f64;
    let (mut x_re, mut x_im, mut e_re, mut e_im) = (0.0, 0.0, 0.0, 0.0);
    for (k, &x) in take.iter().enumerate().skip(at).take(rate as usize) {
        let heard_ns = OUT_LATENCY_NS as f64 + (first_out + k as u64) as f64 * 1e9 / rate as f64;
        let e = sine_at(hz, heard_ns) as f64;
        let (s, c) = (w * k as f64).sin_cos();
        x_re += x as f64 * c;
        x_im -= x as f64 * s;
        e_re += e * c;
        e_im -= e * s;
    }
    let turn = e_im.atan2(e_re) - x_im.atan2(x_re);
    let pi = std::f64::consts::PI;
    (turn + pi).rem_euclid(2.0 * pi) - pi
}

/// S7, the band case on two interfaces with their own clocks: 4 minutes
/// (two of the drift fit's two-minute windows, so the window has slid)
/// on a device 100 ppm fast and one 80 ppm slow (384 and 307 frames
/// adrift by the end, uncorrected, at the 16 kHz this runs at to keep it
/// quick) come out exactly as long as the song time they cover and still
/// on the grid at the end, within a few samples; two tracks on one
/// drifting device stay sample-identical; a device that doesn't drift
/// records exactly the plain cut, untouched.
#[test]
fn takes_on_drifting_devices_stay_aligned_over_four_minutes() {
    const DRIFT_RATE: u32 = 16_000;
    const HZ: f64 = 2.0;
    const SONG_SECONDS: usize = 240;
    let device = |id, frame0_ns, latency_ns, ppm| Device {
        id,
        channels: 1,
        frame0_ns,
        latency_ns,
        captured: 0,
        ppm,
        sine_hz: Some(HZ),
        reads: None,
        output_clock: None,
        impulse: None,
        clicks: None,
    };
    let devices = vec![
        device("fast", 2_000_000, 4_000_000, 100.0),
        device("slow", 500_000, 10_000_000, -80.0),
        device("locked", 1_000_000, 6_000_000, 0.0),
    ];
    let mut rig = Rig::with_rate("drift", devices, DRIFT_RATE, 1024);
    let fast = [rig.add_track("fast", 0), rig.add_track("fast", 0)];
    let slow = rig.add_track("slow", 0);
    let locked = rig.add_track("locked", 0);
    // Connected a little before recording, as in a session.
    rig.advance(DRIFT_RATE as usize * 3 / 1024);

    rig.record_from_stopped();
    let blocks = SONG_SECONDS * DRIFT_RATE as usize / 1024;
    for block in 0..blocks {
        rig.advance(1);
        // Let the writers keep up: the test runs far faster than real
        // time, and a take ring that overflows would fill with silence.
        if block % 64 == 0 {
            let played = rig.out_frames - rig.stamps().play_start_frame;
            while rig
                .app
                .takes
                .active_takes
                .values()
                .any(|t| t.writer.frames_written() + 5 * (DRIFT_RATE as u64) < played)
            {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
    let ids = [fast[0], fast[1], slow, locked];
    let stopping = std::time::Instant::now();
    let corrections = rig.stop_and_wait(std::time::Duration::from_secs(600));
    println!(
        "stopped and placed in {:.1} s",
        stopping.elapsed().as_secs_f64()
    );
    let ppm: Vec<Option<f64>> = ids.iter().map(|id| corrections[id]).collect();
    let stamps = rig.stamps();
    let (start, stop) = (heard_start(&stamps), heard_stop(&stamps));
    let played = (stop - start) as usize;
    assert!(played >= SONG_SECONDS * DRIFT_RATE as usize);

    let takes: Vec<Vec<f32>> = ids
        .iter()
        .map(|&id| {
            let (start_beat, samples) = rig.take(id);
            assert_eq!(start_beat, 0.0, "placed where playback started");
            assert_eq!(samples.len(), played, "exactly as long as the song time");
            samples
        })
        .collect();
    let end = played - DRIFT_RATE as usize;
    for (name, take) in [
        ("fast", &takes[0]),
        ("slow", &takes[2]),
        ("locked", &takes[3]),
    ] {
        let lag = |at| {
            lag_at(take, at, start, HZ, DRIFT_RATE) * DRIFT_RATE as f64
                / (2.0 * std::f64::consts::PI * HZ)
        };
        let (first, last) = (lag(0), lag(end));
        println!("{name}: lag {first:+.2} samples at the start, {last:+.2} at the end");
        assert!(
            first.abs() < 2.0 && last.abs() < 3.0,
            "{name} slid: {first}, {last}"
        );
    }
    assert!((ppm[0].unwrap() - 100.0).abs() < 1.0, "{ppm:?}");
    assert!((ppm[2].unwrap() + 80.0).abs() < 1.0, "{ppm:?}");
    assert_eq!(ppm[0], ppm[1]);
    assert_eq!(ppm[3], None, "a locked device is never corrected");
    assert!(
        takes[0] == takes[1],
        "one device, one correction: sample-identical"
    );
    // The locked device's take is the plain cut, sample for sample.
    let locked_device = rig.device("locked");
    let delta = (OUT_LATENCY_NS - locked_device.frame0_ns) * DRIFT_RATE as i64 / 1_000_000_000;
    assert!(takes[3].iter().enumerate().all(|(k, &s)| {
        s == locked_device.sample((start as i64 + k as i64 + delta) as u64, DRIFT_RATE)
    }));
}

/// Takes on two devices armed together start on the same moment, from
/// reads timed like libpulse's: each device's latency estimate wanders
/// by ±1.5 ms if taken from the reported latency over a short window,
/// differently per device; the long average puts both within 0.2 ms
/// (10 frames) of where their audio was heard, and of each other. Two
/// tracks on one of them stay sample-identical.
#[test]
fn takes_on_two_devices_with_wandering_latency_start_together() {
    const TOLERANCE_FRAMES: i64 = RATE as i64 / 5_000; // 0.2 ms
    let script = |wander_period_s, wander_ns| {
        Some(ReadScript {
            wander_period_s,
            wander_ns,
        })
    };
    let devices = vec![
        Device {
            reads: script(2.3, 1_300_000.0),
            ..m4()
        },
        Device {
            reads: script(4.1, 1_500_000.0),
            ..mic()
        },
    ];
    let mut rig = Rig::new("wander", devices);
    let on_m4 = [rig.add_track("m4", 0), rig.add_track("m4", 1)];
    let on_mic = rig.add_track("mic", 0);
    // Connected a while before recording, as in a session.
    rig.advance(12 * RATE as usize / OUT_BLOCK);
    rig.record_from_stopped();
    rig.advance(40);
    rig.stop();
    let start = heard_start(&rig.stamps());
    let mut errors = Vec::new();
    for (track, device) in [(on_m4[0], "m4"), (on_m4[1], "m4"), (on_mic, "mic")] {
        let (start_beat, samples) = rig.take(track);
        assert_eq!(start_beat, 0.0);
        let error = (samples[0] - ramp_at(rig.device(device), start)) as i64;
        println!("{device}: starts {error:+} frames from where it was heard");
        assert!(samples.windows(2).all(|w| w[1] == w[0] + 1.0), "contiguous");
        errors.push((error, samples));
    }
    assert_eq!(errors[0].1, errors[1].1, "one device: sample-identical");
    for (error, _) in &errors {
        assert!(error.abs() <= TOLERANCE_FRAMES, "{error} frames off");
    }
    let apart = errors[0].0 - errors[2].0;
    assert!(
        apart.abs() <= TOLERANCE_FRAMES,
        "the devices start {apart} frames apart"
    );
}

/// The engine tells plugins a take is running (`IS_RECORDING`) from its
/// start until the take is stopped and placed.
#[test]
fn the_engine_s_record_flag_is_set_during_a_take_and_clear_after() {
    let mut rig = Rig::new("record flag", vec![m4()]);
    rig.add_track("m4", 0);
    rig.advance(4);
    assert!(!rig.engine().is_recording(), "nothing recording yet");
    rig.record_from_stopped();
    rig.advance(10);
    assert!(rig.engine().is_recording(), "a take is running");
    let take = rig.app.takes.active_takes.values().next().unwrap();
    assert_eq!(take.pass, None, "no range, no passes");
    rig.stop();
    assert!(!rig.engine().is_recording(), "the take ended");
}

/// Sets the loop range `[start, end)` beats as a ruler gesture would and
/// pushes it to the engine, as `update()` does every frame.
fn set_range(rig: &mut Rig, start: f32, end: f32) {
    rig.app.begin_loop_range_edit();
    rig.app
        .apply_loop_range_edit(crate::loop_range::LoopRange::new(start, end).unwrap());
    rig.app.end_loop_range_edit();
    rig.app.push_song_loop(rig.app.audio.as_ref().unwrap());
}

/// An armed track and Play just before the range end: the recording
/// flag is up before the first block, which judges the range (inside it)
/// and wraps, though the take itself starts only at the next GUI frame.
#[test]
fn a_take_started_just_before_the_range_end_loops_over_the_range() {
    let mut rig = Rig::new("range play", vec![m4()]);
    let track = rig.add_track("m4", 0);
    set_range(&mut rig, 1.0, 2.0);
    // 200 frames before the range end (24 000 frames a beat): inside the
    // first block.
    rig.app.seek_transport(2.0 - 200.0 / 24_000.0);
    rig.app.recording = true;
    rig.app.toggle_playback();
    assert!(rig.engine().is_recording(), "up before the first block");
    rig.advance(4);
    let at = rig.engine().playhead_beats();
    assert!((1.0..2.0).contains(&at), "wrapped into the range: {at}");
    assert_eq!(rig.app.takes.active_takes.len(), 1);
    rig.stop();
    assert_eq!(rig.placed(track).len(), 2, "the wrap began a second pass");
}

/// A range drawn from the start over the whole song is a range like any other: the take loops.
#[test]
fn a_take_over_a_range_that_covers_the_whole_song_loops() {
    let mut rig = Rig::new("range whole", vec![m4()]);
    let track = rig.add_track("m4", 0);
    let song_end = rig.app.loop_length_beats();
    set_range(&mut rig, 0.0, song_end);
    rig.app.seek_transport(song_end - 200.0 / 24_000.0);
    rig.record_from_stopped();
    rig.advance(8);
    assert!(
        rig.engine().playhead_beats() < song_end,
        "the transport wrapped"
    );
    rig.stop();
    assert!(rig.placed(track).len() > 1, "one clip per pass");
}

/// A quarter beat at 120 BPM and 48 kHz.
const PASS_FRAMES: u64 = 6_000;

/// From the range start through 13 wraps the take stops itself and the transport with it, the
/// file ending exactly where pass 14 would begin.
#[test]
fn a_looped_take_ends_at_the_13th_wrap_and_stops_the_transport() {
    let mut rig = Rig::new("range 13", vec![m4()]);
    let track = rig.add_track("m4", 0);
    set_range(&mut rig, 1.0, 1.25);
    rig.app.seek_transport(1.0);
    rig.record_from_stopped();
    for _ in 0..2500 {
        rig.advance(1);
        if rig.app.takes.active_takes.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(!rig.app.playing, "the transport stopped");
    // Every pass is complete: the passes lie in order, the 13th on top.
    let placed = rig.placed(track);
    assert_eq!(placed.len(), 13);
    for (k, (beat, samples, name)) in placed.iter().enumerate() {
        assert_eq!((*beat, *samples), (1.0, PASS_FRAMES), "pass {k}");
        assert!(
            name.ends_with(&format!(" 01{}.wav", char::from(b'a' + k as u8))),
            "{name}"
        );
    }
}

/// Stopped by hand in the middle of the 4th pass: one clip per pass from its own file, the
/// cut-short last pass under the 3rd (the last complete pass is on top), the original file kept
/// and named by nothing, one marker write's worth of entries and two undo steps: the whole
/// recording, then the passes.
#[test]
fn a_looped_take_stopped_by_hand_lands_as_one_clip_per_pass() {
    let mut rig = Rig::new("range split", vec![m4()]);
    let track = rig.add_track("m4", 0);
    set_range(&mut rig, 1.0, 1.25);
    rig.app.seek_transport(1.0);
    rig.record_from_stopped();
    let original = rig.app.takes.active_takes[&track]
        .writer
        .path()
        .to_path_buf();
    for _ in 0..2500 {
        if rig.engine().pass_stamps().wraps >= 3 {
            break;
        }
        rig.advance(1);
    }
    rig.advance(3);
    let undo_steps = rig.app.undo.undo_stack.len();
    rig.stop();
    let placed = rig.placed(track);
    let total = (std::fs::metadata(&original).unwrap().len() - wav_writer::WAV_HEADER_LEN) / 4;
    let sizes: Vec<u64> = placed.iter().map(|p| p.1).collect();
    let names: Vec<String> = placed.iter().map(|p| p.2.clone()).collect();
    let pinned = |rig: &Rig, i: usize| {
        let track = rig.app.tracks.iter().find(|t| t.id == track).unwrap();
        let placement = &track.sample_instances[i].placement;
        match placement.length {
            crate::clip_placement::PlacementLength::Pinned(beats) => (placement.trim_start, beats),
            crate::clip_placement::PlacementLength::FollowsClip => {
                panic!("a take's clip is pinned")
            }
        }
    };
    let longest_pass = (0..placed.len())
        .map(|i| pinned(&rig, i).1)
        .fold(0.0, f32::max);
    let rest = total - 3 * PASS_FRAMES;
    assert_eq!(
        sizes,
        [PASS_FRAMES, PASS_FRAMES, rest, PASS_FRAMES],
        "a, b, d, c"
    );
    assert!(original.exists(), "the original stays");
    assert!(rig.app.sample_library.iter().all(|c| c.path != original));
    let marked: Vec<_> = rig
        .app
        .save
        .marker
        .takes
        .iter()
        .map(|t| t.path.clone())
        .collect();
    let placed_paths: Vec<_> = (rig.app.sample_library.iter())
        .map(|c| c.path.clone())
        .collect();
    assert_eq!(
        marked, placed_paths,
        "the parts replace the original, in placed order"
    );
    assert_eq!(
        rig.app.undo.undo_stack.len(),
        undo_steps + 2,
        "two undo steps"
    );
    rig.app.undo();
    let whole = rig.placed(track);
    assert_eq!(whole.len(), 1, "the first undo leaves the whole recording");
    let original_name = original.file_name().unwrap().to_string_lossy();
    assert_eq!(
        (whole[0].0, whole[0].1, &whole[0].2[..]),
        (1.0, total, &*original_name)
    );
    let (trim, beats) = pinned(&rig, 0);
    assert_eq!(trim, 0.0, "from the recording's first frame");
    assert!(beats > 3.0 * longest_pass, "all of it: {beats}");
    rig.app.undo();
    assert!(rig.placed(track).is_empty(), "the second undo removes it");
    rig.app.redo();
    rig.app.redo();
    let names_again: Vec<String> = rig.placed(track).iter().map(|p| p.2.clone()).collect();
    assert_eq!(names_again, names, "two redos bring the passes back");
}

/// A part's file name taken already: nothing is split, the one original lands whole.
#[test]
fn a_looped_take_whose_part_name_is_taken_lands_whole() {
    let mut rig = Rig::new("range taken", vec![m4()]);
    let track = rig.add_track("m4", 0);
    set_range(&mut rig, 1.0, 1.25);
    rig.app.seek_transport(1.0);
    rig.record_from_stopped();
    let original = rig.app.takes.active_takes[&track]
        .writer
        .path()
        .to_path_buf();
    let name = original.file_name().unwrap().to_str().unwrap();
    let taken = original.with_file_name(take_writer::part_file_name(name, 1));
    std::fs::write(&taken, b"x").unwrap();
    for _ in 0..2500 {
        if rig.engine().pass_stamps().wraps >= 2 {
            break;
        }
        rig.advance(1);
    }
    let undo_steps = rig.app.undo.undo_stack.len();
    rig.stop();
    assert_eq!(
        rig.app.undo.undo_stack.len(),
        undo_steps + 1,
        "one undo step"
    );
    let placed = rig.placed(track);
    assert_eq!(placed.len(), 1, "one clip");
    assert_eq!(rig.app.sample_library[0].path, original);
    assert_eq!(rig.app.save.marker.takes.len(), 1);
}

/// Mid-recording the take box shows only the pass being recorded.
#[test]
fn the_take_box_follows_the_pass_being_recorded() {
    let mut rig = Rig::new("range pass", vec![m4()]);
    let track = rig.add_track("m4", 0);
    set_range(&mut rig, 1.0, 1.25);
    rig.app.seek_transport(1.0);
    rig.record_from_stopped();
    for _ in 0..2500 {
        if rig.engine().pass_stamps().wraps >= 2 {
            break;
        }
        rig.advance(1);
    }
    let take = &rig.app.takes.active_takes[&track];
    assert_eq!(take.pass, Some((1.0, 2 * PASS_FRAMES)));
    rig.stop();
}

/// Disarmed while playing past the song end, the transport loops again:
/// the next block jumps to the range start.
#[test]
fn a_disarm_past_the_song_end_jumps_to_the_range_start() {
    let mut rig = Rig::new("range disarm", vec![m4()]);
    let track = rig.add_track("m4", 1);
    set_range(&mut rig, 1.0, 2.0);
    // The song is one empty bar: it ends at beat 4.
    rig.app.seek_transport(3.9);
    rig.app.recording = true;
    rig.app.toggle_playback();
    rig.advance(20);
    let at = rig.engine().playhead_beats();
    assert!(at > 4.0, "past the song end while recording: {at}");
    let idx = rig.app.tracks.iter().position(|t| t.id == track).unwrap();
    rig.app.set_track_arm(idx, ArmState::Off);
    rig.advance(1);
    assert!(!rig.engine().is_recording(), "the take is stopping");
    rig.advance(1);
    let at = rig.engine().playhead_beats();
    assert!((1.0..1.1).contains(&at), "back in the range: {at}");
    rig.stop();
    rig.take(track);
}

/// A pass-through reporting latency, standing in for a plugin that has
/// some: only the reported latency matters to take timing.
struct ReportsLatency;
impl crate::effects::Effect for ReportsLatency {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn latent_slot(latency: u32) -> std::sync::Arc<crate::effects::EffectSlot> {
    let slot = crate::effects::EffectSlot::new(
        "Latency".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        Box::new(ReportsLatency),
        None,
    );
    slot.latency
        .store(latency, std::sync::atomic::Ordering::Relaxed);
    slot
}

/// Where a take of a short play-through lands against what the performer
/// heard: the first sample's offset from the input frame captured while
/// output frame `play_start` was rendered, in frames, and the take's length
/// less the frames played. With `lateness` frames between rendering and
/// hearing, the song start is heard `lateness` frames after `play_start`.
fn take_offset_frames(rig: &mut Rig, track: u64) -> (i64, i64) {
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(40);
    rig.stop();
    let stamps = rig.stamps();
    let (start_beat, samples) = rig.take(track);
    assert_eq!(start_beat, 0.0, "placed at the song start");
    let device = rig.device("m4");
    (
        samples[0] as i64 - ramp_at(device, stamps.play_start_frame) as i64,
        samples.len() as i64 - (stamps.play_stop_frame - stamps.play_start_frame) as i64,
    )
}

/// The default master clip alone (4x at 48 kHz) delays what is heard by 11
/// frames: the take holds what was captured while song position 0 was heard.
#[test]
fn a_take_accounts_for_the_master_clips_delay() {
    let mut rig = Rig::new("clip delay", vec![m4()]);
    let track = rig.add_track("m4", 0);
    let clip = crate::oversampling::latency_frames(rig.engine().oversampling_factor()) as i64;
    assert_eq!(clip, 11);
    assert_eq!(take_offset_frames(&mut rig, track), (clip, 0));
}

/// A latency effect on Master delays what is heard by its latency, on top
/// of the clip's.
#[test]
fn a_take_accounts_for_the_master_chains_latency() {
    let mut rig = Rig::new("master latency", vec![m4()]);
    let track = rig.add_track("m4", 0);
    rig.engine()
        .master_effects
        .edit(|slots| slots.push(latent_slot(480)));
    rig.advance(4);
    assert_eq!(take_offset_frames(&mut rig, track), (480 + 11, 0));
}

/// A latency effect on a track raises the path compensation every track
/// is delayed to, so the master hears the song that much late.
#[test]
fn a_take_accounts_for_a_tracks_latency_through_path_compensation() {
    let mut rig = Rig::new("track latency", vec![m4()]);
    let track = rig.add_track("m4", 0);
    let other = rig.app.add_track(crate::InstrumentKind::Bus);
    rig.app.tracks[other]
        .track
        .effects
        .edit(|slots| slots.push(latent_slot(300)));
    rig.advance(4);
    assert_eq!(take_offset_frames(&mut rig, track), (300 + 11, 0));
}

/// A take track under an Input Bus with a hardware rope: the rope's applied latency is the
/// Bus's own latency, so every other path (and what the performer hears) waits for it and
/// the take starts that much later on the capture's clock. Without the rope, nothing changes.
#[test]
fn takes_are_placed_by_the_applied_latency() {
    use crate::app_bus_hardware::{BusHardware, HardwareKind};
    let place = |roped: bool| {
        let mut rig = Rig::new("hardware return", vec![m4()]);
        let track = rig.add_track("m4", 0);
        let out = rig.app.add_track(crate::InstrumentKind::Bus);
        let out_id = rig.app.tracks[out].id;
        rig.app.tracks[out].set_hardware(Some(BusHardware::new(HardwareKind::Output)));
        let input = rig.app.add_track(crate::InstrumentKind::Bus);
        let input_id = rig.app.tracks[input].id;
        rig.app.tracks[input].set_hardware(Some(BusHardware::new(HardwareKind::Input)));
        rig.app.tracks[input].latency_base_frames = 480;
        let take = rig.app.tracks.iter().position(|t| t.id == track).unwrap();
        rig.app.tracks[take].linked_to = Some(input_id);
        // A muted take track plays live: the hardware return is what is heard.
        rig.app.tracks[take].muted = true;
        if roped {
            assert_eq!(rig.app.connect_hardware_rope(out_id, input_id), Ok(()));
            rig.app.tracks[input].latency_measured_for = Some(out_id);
            rig.app.tracks[input].latency_base_frames = 480;
        }
        rig.app.publish_hardware();
        rig.advance(4);
        take_offset_frames(&mut rig, track)
    };
    assert_eq!(place(false), (11, 0));
    assert_eq!(place(true), (480 + 11, 0));
}

/// While stopped nothing is heard late: the stamps carry no lateness, and
/// a take's stop anchor on the stopped transport is the plain block end.
#[test]
fn stamps_while_stopped_carry_no_lateness() {
    let mut rig = Rig::new("stopped", vec![m4()]);
    rig.engine()
        .master_effects
        .edit(|slots| slots.push(latent_slot(480)));
    rig.advance(6);
    let stamps = rig.stamps();
    assert!(!stamps.latest_playing);
    assert_eq!(stamps.latest_lateness, 0);
    assert_eq!(
        crate::take_timing::resolve_stop(crate::take_timing::StopAnchor::Now, &stamps),
        Some(stamps.latest_frame + stamps.latest_frames)
    );
}

/// The output frame where the latest play start is heard.
fn heard_start(stamps: &TransportStamps) -> u64 {
    stamps.play_start_frame + stamps.play_start_lateness
}

/// The output frame where the latest stop is heard.
fn heard_stop(stamps: &TransportStamps) -> u64 {
    stamps.play_stop_frame + stamps.play_stop_lateness
}

/// The ramp's values are consecutive frame numbers: a take with no hole and no repeat.
fn assert_unbroken_ramp(samples: &[f32]) {
    assert!(!samples.is_empty(), "the take holds audio");
    for pair in samples.windows(2) {
        assert_eq!(pair[1], pair[0] + 1.0, "a hole or a repeat in the take");
    }
}

#[test]
fn a_shutdown_at_an_equal_rate_ends_the_take_with_its_frames_intact() {
    let mut rig = Rig::new("shutdown", vec![m4()]);
    let track = rig.add_track("m4", 0);
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(60);
    let captured_before = rig.device("m4").captured;
    rig.driver.shutdown("test server went away");
    // The GUI frame that notices it: the watchdog ends the take, then rebuilds.
    rig.app.check_audio_watchdog();
    let status = rig.app.status.text().unwrap().to_string();
    assert!(
        status.contains("Recording stopped: test server went away. The takes are kept."),
        "{status}"
    );
    assert!(rig.driver.has_stream(), "the stream is back");
    for _ in 0..2500 {
        rig.advance(1);
        if rig.app.takes.active_takes.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(rig.app.takes.active_takes.is_empty(), "the take completed");
    let (_, samples) = rig.take(track);
    assert_unbroken_ramp(&samples);
    // Everything pushed before the shutdown is in the file (the stop lands on or after the
    // latest block, which had read all of it).
    let last = *samples.last().unwrap() as u64;
    assert!(last >= captured_before, "{last} < {captured_before}");
}

#[test]
fn a_quantum_change_with_no_rebuild_keeps_the_take() {
    let mut rig = Rig::new("quantum", vec![m4()]);
    let track = rig.add_track("m4", 0);
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(40);
    rig.driver.latency_changed();
    rig.app.check_audio_watchdog();
    rig.advance(40);
    assert!(rig.app.takes.take_running(), "the take runs on");
    assert!(rig.app.takes.active_takes[&track].stop.is_none());
    rig.stop();
    let (_, samples) = rig.take(track);
    assert_unbroken_ramp(&samples);
}

/// Two fake backends under an `AutoBackend`; the first fails its next open (`d1`), so the
/// rebuild falls back to the second. Each carries its own inputs.
fn fallback_rig(tag: &str) -> (Rig, FakeDriver, Arc<FakeInputBackend>) {
    fallback_rig_from(tag, |first| first.named("first"))
}

fn fallback_rig_from(
    tag: &str,
    first_as: fn(FakeBackend) -> FakeBackend,
) -> (Rig, FakeDriver, Arc<FakeInputBackend>) {
    let first_inputs = FakeInputBackend::new(&[("m4", 4), ("first_only", 1)]);
    let second_inputs = FakeInputBackend::new(&[("m4", 4), ("second_only", 1)]);
    let (first, d1) = FakeBackend::with_capture_inputs((RATE, RATE), first_inputs.clone());
    let (second, d2) = FakeBackend::with_capture_inputs((RATE, RATE), second_inputs.clone());
    let auto = crate::audio_backend::auto::AutoBackend::new(
        vec![Box::new(first_as(first)), Box::new(second.named("second"))],
        None,
    );
    let rig = Rig::on_backend(
        tag,
        vec![m4()],
        RATE,
        OUT_BLOCK,
        Box::new(auto),
        d1,
        first_inputs,
    );
    (rig, d2, second_inputs)
}

#[test]
fn a_backend_change_relists_sources_and_reconnects_bound_tracks() {
    let (mut rig, d2, second_inputs) = fallback_rig("relist");
    let track = rig.add_track("m4", 0);
    let idx = rig.app.tracks.iter().position(|t| t.id == track).unwrap();
    assert_eq!(rig.engine().backend_name(), "first");
    let opened_before = second_inputs.devices_opened();
    rig.driver.shutdown("first went away");
    rig.driver.fail_next_open("gone");
    rig.app.check_audio_watchdog();
    assert_eq!(rig.engine().backend_name(), "second");
    assert!(d2.has_stream());
    for _ in 0..2500 {
        rig.app.update_recording();
        rig.app.poll_input_sources();
        rig.app.poll_pending_input_connects();
        if second_inputs.devices_opened() > opened_before
            && rig.app.tracks[idx].track.input_capture().is_some()
            && rig.app.input_sources.iter().any(|s| s.id == "second_only")
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(
        second_inputs.devices_opened() > opened_before,
        "reconnected on the second"
    );
    assert!(rig.app.tracks[idx].track.input_capture().is_some());
    let ids: Vec<&str> = rig
        .app
        .input_sources
        .iter()
        .map(|s| s.id.as_str())
        .collect();
    assert!(
        ids.contains(&"second_only") && !ids.contains(&"first_only"),
        "{ids:?}"
    );
}

#[test]
fn a_running_take_ends_with_its_frames_when_the_backend_changes() {
    let (mut rig, d2, _second_inputs) = fallback_rig("takechange");
    let track = rig.add_track("m4", 0);
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(60);
    let captured_before = rig.device("m4").captured;
    rig.driver.shutdown("first went away");
    rig.driver.fail_next_open("gone");
    rig.app.check_audio_watchdog();
    assert_eq!(rig.engine().backend_name(), "second");
    // The new stream counts frames from 0; bring it level with the rig's clock.
    d2.pump_blocks(
        (rig.out_frames / rig.out_block as u64) as usize,
        rig.out_block,
    );
    rig.driver = d2;
    rig.advance(1);
    assert!(
        rig.app
            .takes
            .active_takes
            .get(&track)
            .is_none_or(|t| t.stop.is_some()),
        "the take is ending"
    );
    for _ in 0..2500 {
        rig.advance(1);
        if rig.app.takes.active_takes.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(
        rig.app.takes.active_takes.is_empty(),
        "the take completed: {:?} captured {} before {captured_before} stamps {:?}",
        rig.app
            .takes
            .active_takes
            .values()
            .map(|t| t.stop)
            .collect::<Vec<_>>(),
        rig.device("m4").captured,
        rig.stamps().latest_frame
    );
    let (_, samples) = rig.take(track);
    assert_unbroken_ramp(&samples);
    let last = *samples.last().unwrap() as u64;
    assert!(last >= captured_before, "{last} < {captured_before}");
}

#[test]
fn a_backend_change_keeps_the_recording_stopped_note_in_the_status_line() {
    let (mut rig, d2, _second_inputs) = fallback_rig("takenote");
    rig.add_track("m4", 0);
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(60);
    rig.driver.shutdown("first went away");
    rig.driver.fail_next_open("gone");
    rig.app.check_audio_watchdog();
    d2.pump_blocks(
        (rig.out_frames / rig.out_block as u64) as usize,
        rig.out_block,
    );
    rig.driver = d2;
    rig.advance(1);
    let status = rig.app.status.text().unwrap().to_string();
    assert!(status.contains("Recording stopped"), "{status}");
    assert!(status.contains("Audio backend is now"), "{status}");
}

#[test]
fn a_take_ended_by_a_lost_driver_is_still_named_after_the_fallback() {
    crate::settings::with_temp_config_home(|| {
        let (mut rig, ..) = fallback_rig_from("drivernote", |first| {
            first.with_drivers(&["Alpha"], Some("Alpha"))
        });
        rig.add_track("m4", 0);
        rig.advance(4);
        rig.record_from_stopped();
        rig.advance(60);
        rig.driver.reset_requested("Alpha asked to be restarted.");
        for (at, ends) in [(1.0, "Trying again…"), (5.0, "Alpha stopped responding.")] {
            rig.driver.fail_next_open("gone");
            rig.app.ui_time = at;
            rig.app.status.tick(at);
            rig.app.check_audio_watchdog();
            let status = rig.app.status.text().unwrap();
            assert!(status.starts_with("Recording stopped"), "{status}");
            assert!(status.ends_with(ends), "{status}");
        }
    });
}

#[test]
fn a_stream_that_loses_its_server_mid_take_ends_the_take_and_follows_the_fallbacks_rate() {
    let (mut rig, d2, _second_inputs) = fallback_rig("serverlost");
    let track = rig.add_track("m4", 0);
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(60);
    d2.grant_on_next_open(44_100);
    rig.driver.shutdown("server gone");
    rig.driver.fail_next_open("gone");
    rig.app.check_audio_watchdog();
    assert_eq!(rig.engine().backend_name(), "second");
    assert_eq!(rig.engine().sample_rate, 44_100, "the fallback's rate");
    let status = rig.app.status.text().unwrap().to_string();
    assert!(status.contains("server gone"), "{status}");
    assert!(
        rig.app
            .takes
            .active_takes
            .get(&track)
            .is_none_or(|t| t.stop.is_some()),
        "the take is ending"
    );
}

#[test]
fn freewheel_refuses_a_take_with_a_status_line() {
    let mut rig = Rig::new("freewheel", vec![m4()]);
    let track = rig.add_track("m4", 0);
    rig.advance(4);
    rig.driver.set_freewheeling(true);
    assert!(rig.engine().freewheeling());
    rig.record_from_stopped();
    assert!(!rig.app.takes.take_running(), "no take started");
    assert!(!rig.app.takes.active_takes.contains_key(&track));
    assert_eq!(
        rig.app.status.text(),
        Some("Recording is off while JACK freewheels.")
    );
    rig.driver.set_freewheeling(false);
    assert!(!rig.engine().freewheeling());
}

#[test]
fn a_quantum_change_rebuilds_nothing() {
    let mut rig = Rig::new("quantum rebuild", vec![m4()]);
    rig.advance(4);
    for frames in [128, 512, 64] {
        rig.driver.pump(frames);
        assert_eq!(rig.engine().observed_buffer_frames(), Some(frames as u32));
        assert!(!rig.engine().take_needs_rebuild(), "{frames}: no rebuild");
    }
}

#[test]
fn the_app_input_backend_is_the_engines() {
    let rig = Rig::new("engines", vec![m4()]);
    let engines = rig.engine().input_backend().unwrap();
    assert!(Arc::ptr_eq(&rig.app.input_backend(), &engines));
    let app = SlimphonicApp::for_test();
    // No engine: the platform default, not the engine's fake.
    assert!(!Arc::ptr_eq(&app.input_backend(), &engines));
}

/// Output latency of the output-clock tests, in frames (the fake's is in ns).
const OUT_LATENCY_FRAMES: u32 = 200;

fn on_output_clock(id: &'static str, in_latency: u32) -> Device {
    Device {
        id,
        channels: 1,
        frame0_ns: 0,
        latency_ns: 0,
        captured: 0,
        ppm: 0.0,
        sine_hz: None,
        reads: None,
        output_clock: Some(in_latency),
        impulse: None,
        clicks: None,
    }
}

/// A rig whose output reports exactly [`OUT_LATENCY_FRAMES`] of latency, once a block has said so.
fn output_clock_rig(tag: &str, devices: Vec<Device>) -> Rig {
    let mut rig = Rig::new(tag, devices);
    // Rounded up: a floor in ns would convert back to 199 frames.
    rig.driver
        .set_output_latency_ns(frames_to_ns(OUT_LATENCY_FRAMES as u64, RATE) as u64 + 1);
    rig.advance(2);
    rig
}

/// Records one take on `id` from a stopped song and returns it with the first heard frame.
fn record_output_clock_take(rig: &mut Rig, id: &'static str) -> (Vec<f32>, u64) {
    let track = rig.add_track(id, 0);
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(40);
    rig.stop();
    let start = heard_start(&rig.stamps());
    (rig.take(track).1, start)
}

/// A device on the output's clock: input 100 frames, output 200: the take's first frame is the
/// heard frame plus 300, and a record offset moves it on by exactly that.
#[test]
fn fake_latencies_100_and_200_start_the_take_at_the_heard_frame_plus_300() {
    for (offset_us, offset_frames) in [(0, 0u64), (1000, 48)] {
        let mut rig = output_clock_rig("oc300", vec![on_output_clock("oc", 100)]);
        rig.app
            .takes
            .record_offsets_us
            .insert("oc".to_string(), offset_us);
        let (samples, start) = record_output_clock_take(&mut rig, "oc");
        assert_eq!(
            samples[0],
            (start + 300 + offset_frames + 1) as f32,
            "offset {offset_frames}"
        );
        assert!(samples
            .iter()
            .enumerate()
            .all(|(k, &s)| s == (start + 300 + offset_frames + k as u64 + 1) as f32));
    }
}

/// The same sound event, 1000 frames into the song, lands on the same song frame in the takes
/// of two inputs with different latencies.
#[test]
fn two_output_clock_inputs_with_different_latencies_place_one_event_on_the_same_song_frame() {
    let mut rig = output_clock_rig(
        "oc two",
        vec![on_output_clock("a", 100), on_output_clock("b", 150)],
    );
    let (ta, tb) = (rig.add_track("a", 0), rig.add_track("b", 0));
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(1);
    let start = heard_start(&rig.stamps());
    // Heard at start + 1000, converted that much later (output + input latency).
    for device in &mut rig.devices {
        let in_latency = u64::from(device.output_clock.unwrap());
        device.impulse = Some(start + 1000 + OUT_LATENCY_FRAMES as u64 + in_latency);
    }
    rig.advance(40);
    rig.stop();
    for track in [ta, tb] {
        let (_, samples) = rig.take(track);
        let at: Vec<usize> = (0..samples.len()).filter(|&k| samples[k] == 1.0).collect();
        assert_eq!(at, vec![1000], "track {track}");
    }
}

/// Four tracks on four channels of one device on the output's clock: every take starts on the
/// same song frame and ends on the same one.
#[test]
fn n_tracks_on_one_output_clock_device_start_and_stop_on_the_same_frame() {
    let mut device = on_output_clock("quad", 100);
    device.channels = 4;
    let mut rig = output_clock_rig("oc quad", vec![device]);
    let tracks: Vec<u64> = (0..4).map(|ch| rig.add_track("quad", ch)).collect();
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(40);
    rig.stop();
    let stamps = rig.stamps();
    let takes: Vec<(f32, Vec<f32>)> = tracks.iter().map(|t| rig.take(*t)).collect();
    for (start, samples) in &takes {
        assert_eq!(*start, takes[0].0, "one start");
        assert_eq!(samples, &takes[0].1, "one take, sample for sample");
    }
    assert_eq!(
        takes[0].1.len() as u64,
        heard_stop(&stamps) - heard_start(&stamps)
    );
    assert_eq!(
        takes[0].1[0],
        (heard_start(&stamps) + 100 + OUT_LATENCY_FRAMES as u64 + 1) as f32
    );
}

/// A device on the output's clock is never drift-corrected: no correction on the take, and the
/// file holds exactly the frames played.
#[test]
fn an_output_clock_take_is_never_resampled() {
    let mut rig = output_clock_rig("oc resample", vec![on_output_clock("oc", 100)]);
    let track = rig.add_track("oc", 0);
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(400);
    let corrections = rig.stop_and_wait(std::time::Duration::from_secs(20));
    assert_eq!(corrections.get(&track), Some(&None), "drift_ppm stays None");
    let stamps = rig.stamps();
    let (_, samples) = rig.take(track);
    assert_eq!(
        samples.len() as u64,
        heard_stop(&stamps) - heard_start(&stamps)
    );
}

/// A device with `output_clock: None` takes today's branch: the delta comes from the two
/// frame-0 stamps.
#[test]
fn a_device_with_output_clock_none_takes_todays_branch_unchanged() {
    let mut rig = Rig::new("own clock", vec![m4()]);
    let track = rig.add_track("m4", 0);
    rig.advance(4);
    let capture = rig.app.tracks.iter().find(|t| t.id == track).unwrap();
    assert_eq!(
        capture.track.input_capture().unwrap().clock().output_clock,
        None
    );
    rig.record_from_stopped();
    rig.advance(40);
    rig.stop();
    let start = heard_start(&rig.stamps());
    let (_, samples) = rig.take(track);
    assert_eq!(samples[0], ramp_at(rig.device("m4"), start));
}

#[test]
fn port_removal_mid_take_keeps_the_frames() {
    let mut rig = Rig::new("portgone", vec![on_output_clock("m4", 100)]);
    let track = rig.add_track("m4", 0);
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(60);
    let captured_before = rig.device("m4").captured;
    // The source port is unregistered: the device dies, nothing feeds it any more.
    assert!(rig.inputs.kill("m4"));
    for _ in 0..2500 {
        rig.advance(1);
        if rig.app.takes.active_takes.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(rig.app.takes.active_takes.is_empty(), "the take completed");
    let (_, samples) = rig.take(track);
    assert_unbroken_ramp(&samples);
    let last = *samples.last().unwrap() as u64;
    assert!(last + 1 >= captured_before, "{last} < {captured_before}");
}

/// A rig on `sources` (id, display name, channels) with one Recording track whose saved
/// binding names `saved_id` and `saved_name`, reconnected the way a project load does.
fn rig_with_saved_binding(
    tag: &str,
    sources: &[(&str, &str, u8)],
    saved_id: &str,
    saved_name: Option<&str>,
) -> (Rig, usize) {
    let inputs = FakeInputBackend::described(sources);
    let (backend, driver) = FakeBackend::with_capture_inputs((RATE, RATE), inputs.clone());
    let mut rig = Rig::on_backend(
        tag,
        Vec::new(),
        RATE,
        OUT_BLOCK,
        Box::new(backend),
        driver,
        inputs,
    );
    let idx = rig.app.add_track(crate::InstrumentKind::Recording);
    rig.app.tracks[idx].audio_input = Some(AudioInputBinding {
        origin: crate::InputOrigin::Device {
            source_id: saved_id.to_string(),
            source_channels: 1,
            source_name: saved_name.map(str::to_string),
        },
        channels: InputChannels::Mono(0),
        display_name: "Saved (In)".to_string(),
        arm: ArmState::WithDaw,
    });
    rig.app.reconnect_track_input(idx);
    (rig, idx)
}

fn wait_for_capture(rig: &mut Rig, idx: usize) -> bool {
    for _ in 0..2500 {
        rig.app.poll_pending_input_connects();
        if rig.app.tracks[idx].track.input_capture().is_some() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    false
}

fn saved_id_of(rig: &Rig, idx: usize) -> String {
    rig.app.tracks[idx]
        .audio_input
        .as_ref()
        .unwrap()
        .device_source_id()
        .unwrap()
        .to_string()
}

#[test]
fn a_project_saved_on_pulse_finds_its_input_on_jack_by_name() {
    let (mut rig, idx) = rig_with_saved_binding(
        "pulse2jack",
        &[
            ("Other:capture_1", "Other", 1),
            ("Family 17h:capture_FL", "Family 17h", 1),
        ],
        "alsa_input.pci-0000_06_00.6.analog-stereo",
        Some("Family 17h"),
    );
    assert!(wait_for_capture(&mut rig, idx), "found by its name");
    assert_eq!(
        rig.app.status.text(),
        Some("Input Family 17h found on fake")
    );
    assert_eq!(rig.inputs.devices_opened(), 1);
    assert_eq!(
        saved_id_of(&rig, idx),
        "alsa_input.pci-0000_06_00.6.analog-stereo",
        "the project keeps working on its own backend"
    );
}

#[test]
fn a_project_saved_on_jack_finds_its_input_on_pulse_by_name() {
    let (mut rig, idx) = rig_with_saved_binding(
        "jack2pulse",
        &[
            ("alsa_input.usb-other", "Other", 1),
            ("alsa_input.pci-0000_06_00.6.analog-stereo", "Family 17h", 1),
        ],
        "Family 17h:capture_FL",
        Some("Family 17h"),
    );
    assert!(wait_for_capture(&mut rig, idx), "found by the client name");
    assert_eq!(
        rig.app.status.text(),
        Some("Input Family 17h found on fake")
    );
}

#[test]
fn no_match_takes_the_missing_input_path() {
    let (mut rig, idx) = rig_with_saved_binding(
        "nomatch",
        &[("alsa_input.usb-other", "Other", 1)],
        "Gone:capture_1",
        Some("Gone"),
    );
    assert!(!wait_for_capture(&mut rig, idx));
    assert!(
        rig.app.tracks[idx].audio_input.is_some(),
        "the binding stays"
    );
}

#[test]
fn save_and_reopen_after_a_fallback_keeps_the_saved_id() {
    let (mut rig, idx) = rig_with_saved_binding(
        "keepid",
        &[("Family 17h:capture_FL", "Family 17h", 1)],
        "alsa_input.pci-0000_06_00.6.analog-stereo",
        Some("Family 17h"),
    );
    assert!(wait_for_capture(&mut rig, idx));
    let data = crate::app_project_io::audio_input_to_data(rig.app.tracks[idx].audio_input.as_ref());
    let reopened = crate::app_project_io::audio_input_from_data(data).unwrap();
    assert_eq!(
        reopened.device_source_id(),
        Some("alsa_input.pci-0000_06_00.6.analog-stereo")
    );
    assert!(matches!(
        reopened.origin,
        crate::InputOrigin::Device { source_name: Some(ref n), .. } if n == "Family 17h"
    ));
}

#[test]
fn undo_of_a_rebind_restores_the_old_binding() {
    let (mut rig, idx) = rig_with_saved_binding(
        "rebindundo",
        &[
            ("Family 17h:capture_FL", "Family 17h", 1),
            ("Other:capture_1", "Other", 1),
        ],
        "alsa_input.pci-0000_06_00.6.analog-stereo",
        Some("Family 17h"),
    );
    assert!(wait_for_capture(&mut rig, idx));
    let other = rig.inputs.source("Other:capture_1");
    rig.app
        .connect_track_input(idx, &other, "In", InputChannels::Mono(0));
    assert_eq!(
        saved_id_of(&rig, idx),
        "Other:capture_1",
        "the rebind rewrote the id"
    );
    rig.app.undo();
    assert_eq!(
        saved_id_of(&rig, idx),
        "alsa_input.pci-0000_06_00.6.analog-stereo"
    );
}

/// Polls until the gain worker started by the last connect has landed.
fn settle_gain_work(rig: &mut Rig) {
    for _ in 0..2500 {
        rig.app.poll_pending_input_connects();
        if rig.app.input_state.gain_work.is_empty() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("the gain worker never finished");
}

#[test]
fn a_first_connect_sets_the_gain_to_zero_and_remembers_it() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("gainfirst", vec![mic()]);
        rig.inputs.set_system_gain(Some(60.0));
        rig.add_track("mic", 0);
        settle_gain_work(&mut rig);
        assert_eq!(rig.inputs.system_gain(), Some(0.0));
        assert_eq!(crate::settings::load_input_gain("mic"), Some(0.0));
        assert_eq!(
            rig.app.status.text(),
            Some("Input gain of mic set to 0 dB (was +60 dB, the system setting)")
        );
        assert_eq!(
            rig.app.input_state.gains["mic"].as_ref().map(|g| g.db),
            Ok(0.0)
        );
    });
}

#[test]
fn a_later_connect_reapplies_the_remembered_gain() {
    crate::settings::with_temp_config_home(|| {
        crate::settings::save_input_gain("mic", 3.0).unwrap();
        let mut rig = Rig::new("gainlater", vec![mic()]);
        rig.inputs.set_system_gain(Some(60.0));
        rig.add_track("mic", 0);
        settle_gain_work(&mut rig);
        assert_eq!(rig.inputs.system_gain(), Some(3.0));
        assert_eq!(
            rig.app.status.text(),
            Some("Input gain of mic: +3 dB (remembered)")
        );
    });
}

#[test]
fn a_source_without_gain_leaves_the_status_line_alone() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("gainnone", vec![mic()]);
        rig.add_track("mic", 0);
        settle_gain_work(&mut rig);
        assert!(!rig
            .app
            .status
            .text()
            .is_some_and(|s| s.contains("Input gain")));
        assert_eq!(crate::settings::load_input_gain("mic"), None);
        assert!(rig.app.input_state.gains["mic"].is_err());
    });
}

// Take tracks under an Input Bus (External Hardware U5).

impl Rig {
    /// An audio Input Bus on `device`'s `channel` (mono), its port picked.
    fn add_input_bus(&mut self, device: &str, channel: u8) -> u64 {
        use crate::app_bus_hardware::{HardwareKind, PortPick};
        use crate::ui::bus_window::BusAction;
        let idx = self.app.add_track(crate::InstrumentKind::Bus);
        let id = self.app.tracks[idx].id;
        self.app.input_sources.push(self.inputs.source(device));
        self.app
            .apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
        self.app.apply_bus_action(
            id,
            BusAction::SetPort(Some(PortPick::Audio {
                device: device.into(),
                ports: vec![format!("Input {}", channel + 1)],
            })),
        );
        id
    }

    /// Arms `bus` with the DAW (making its take track), renames the take track uniquely (takes
    /// are files in the temp dir) and waits until it and the Bus are connected.
    fn arm_bus(&mut self, bus: u64) -> u64 {
        use crate::ui::bus_window::BusAction;
        self.app
            .apply_bus_action(bus, BusAction::SetArm(ArmState::WithDaw));
        let take_idx = self
            .app
            .take_track_idx(bus)
            .expect("arming made the take track");
        self.app.tracks[take_idx].name = format!("Align {} take", self.tag);
        let take = self.app.tracks[take_idx].id;
        for _ in 0..2500 {
            self.app.poll_pending_input_connects();
            let connected = |rig: &Rig, id: u64| {
                rig.app
                    .tracks
                    .iter()
                    .find(|t| t.id == id)
                    .is_some_and(|t| t.track.input_capture().is_some())
            };
            if connected(self, take) && connected(self, bus) {
                self.app.push_mutes_to_engine();
                return take;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the take track never connected");
    }

    fn track(&mut self, id: u64) -> &mut crate::Track {
        self.app.tracks.iter_mut().find(|t| t.id == id).unwrap()
    }

    /// The loudest sample of the last output block.
    fn output_peak(&self) -> f32 {
        self.driver.output().iter().fold(0.0, |m, s| s.abs().max(m))
    }
}

#[test]
fn arming_an_input_bus_creates_its_take_track() {
    let mut rig = Rig::new("take track", vec![m4()]);
    let bus = rig.add_input_bus("m4", 1);
    assert!(
        rig.app.take_track_idx(bus).is_none(),
        "a port alone makes none"
    );
    let take = rig.arm_bus(bus);
    // Arming again finds the same one.
    rig.app.set_track_arm(
        rig.app.tracks.iter().position(|t| t.id == bus).unwrap(),
        ArmState::WithDaw,
    );
    assert_eq!(
        rig.app.take_track_idx(bus).map(|i| rig.app.tracks[i].id),
        Some(take)
    );
    let bus_idx = rig.app.tracks.iter().position(|t| t.id == bus).unwrap();
    let take_idx = rig.app.take_track_idx(bus).unwrap();
    assert_eq!(take_idx, bus_idx + 1, "right below its Bus");
    let t = &rig.app.tracks[take_idx];
    assert!(t.is_take_track() && t.muted, "muted by default");
    assert_eq!((t.parent_id, t.linked_to), (Some(bus), Some(bus)));
    assert_eq!(t.kind, crate::TrackKind::Recording);
    assert!(matches!(
        t.audio_input.as_ref().map(|b| (&b.origin, b.arm)),
        Some((crate::InputOrigin::Parent, ArmState::WithDaw))
    ));
    assert!(t.route_targets.is_empty(), "it feeds its Bus, not Master");
    assert_eq!(
        crate::track_hierarchy::check_invariants(&rig.app.tracks),
        Ok(())
    );
    assert!(rig.app.connection_edges().contains(&(take, bus)));
    // Disarming the Bus disarms the take track.
    rig.app.set_track_arm(bus_idx, ArmState::Off);
    assert_eq!(
        rig.app.tracks[take_idx].audio_input.as_ref().unwrap().arm,
        ArmState::Off
    );
}

impl Rig {
    /// Moves `bus`'s port to `channel` (mono), as the Bus window's port picker does.
    fn set_bus_channel(&mut self, bus: u64, channel: u8) {
        use crate::app_bus_hardware::PortPick;
        use crate::ui::bus_window::BusAction;
        self.app.apply_bus_action(
            bus,
            BusAction::SetPort(Some(PortPick::Audio {
                device: "m4".into(),
                ports: vec![format!("Input {}", channel + 1)],
            })),
        );
    }

    /// The channels `id`'s binding records and whether it follows its Bus (`Parent`).
    fn binding_of(&self, id: u64) -> Option<(crate::app_inputs::InputChannels, bool)> {
        let t = self.app.tracks.iter().find(|t| t.id == id)?;
        let b = t.audio_input.as_ref()?;
        Some((b.channels, matches!(b.origin, crate::InputOrigin::Parent)))
    }
}

#[test]
fn a_take_track_shows_no_input_button() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("take nobutton", vec![m4()]);
        let _files = TakeFiles(rig.tag.clone());
        let bus = rig.add_input_bus("m4", 1);
        let take = rig.arm_bus(bus);
        let idx = rig.app.tracks.iter().position(|t| t.id == take).unwrap();
        assert!(!rig.app.tracks[idx].accepts_audio_input());
        // Every way to give it an input of its own is refused.
        let before = rig.binding_of(take);
        let source = rig.inputs.source("m4");
        rig.app.connect_track_input(
            idx,
            &source,
            "Input 1",
            crate::app_inputs::InputChannels::Mono(0),
        );
        rig.app.disconnect_track_input(idx);
        rig.app
            .connect_track_source(idx, bus, crate::app_inputs::InputChannels::Stereo(0, 1));
        assert_eq!(rig.binding_of(take), before);
        assert!(rig.app.dialogs.question.is_none());
    });
}

#[test]
fn changing_the_bus_input_rebinds_the_take() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("take rebind", vec![m4()]);
        let _files = TakeFiles(rig.tag.clone());
        let bus = rig.add_input_bus("m4", 1);
        let take = rig.arm_bus(bus);
        assert_eq!(
            rig.binding_of(take),
            Some((crate::app_inputs::InputChannels::Mono(1), true))
        );
        rig.set_bus_channel(bus, 3);
        assert_eq!(
            rig.binding_of(take),
            Some((crate::app_inputs::InputChannels::Mono(3), true))
        );
        assert_eq!(
            rig.binding_of(take),
            rig.binding_of(bus).map(|(c, _)| (c, true))
        );
    });
}

#[test]
fn a_take_tracks_input_follows_its_bus_on_change_load_and_undo() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("take follows", vec![m4()]);
        let _files = TakeFiles(rig.tag.clone());
        let bus = rig.add_input_bus("m4", 1);
        let take = rig.arm_bus(bus);
        let follows = |rig: &Rig, channel: u8| {
            assert_eq!(
                rig.binding_of(take),
                Some((crate::app_inputs::InputChannels::Mono(channel), true))
            );
            assert_eq!(
                rig.binding_of(bus).map(|b| b.0),
                Some(crate::app_inputs::InputChannels::Mono(channel))
            );
        };
        rig.set_bus_channel(bus, 2);
        follows(&rig, 2);
        rig.app.undo();
        follows(&rig, 1);
        rig.app.redo();
        follows(&rig, 2);

        let dir = TestDir::new("slimphonic-take-follows");
        rig.app.save.home = crate::app_state::ProjectHome::Saved(dir.to_path_buf());
        rig.app
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("saves");
        rig.set_bus_channel(bus, 0);
        rig.app.open_project(dir.to_path_buf()).expect("opens");
        // Ids are renumbered by a load: find the take track by its role.
        let take = rig
            .app
            .tracks
            .iter()
            .find(|t| t.is_take_track())
            .map(|t| t.id)
            .expect("the take track is back");
        assert_eq!(
            rig.binding_of(take),
            Some((crate::app_inputs::InputChannels::Mono(2), true))
        );
    });
}

#[test]
fn a_take_track_loaded_with_other_channels_rebinds_to_its_bus() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("take hand edit", vec![m4()]);
        let _files = TakeFiles(rig.tag.clone());
        let bus = rig.add_input_bus("m4", 1);
        rig.arm_bus(bus);
        let dir = TestDir::new("slimphonic-take-edit");
        rig.app.save.home = crate::app_state::ProjectHome::Saved(dir.to_path_buf());
        rig.app
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("saves");
        let mut edited = 0;
        for lane in crate::project::saved_lanes(&dir) {
            let sound = dir.join(crate::project::pieces::sound_file(lane.id));
            crate::project::edit_piece(&sound, |t: &mut serde_json::Value| {
                if t["audio_input"]["kind"] == "Parent" {
                    t["audio_input"]["channels"] =
                        serde_json::json!({"kind": "Mono", "channel": 3});
                    edited += 1;
                }
            });
        }
        assert_eq!(edited, 1, "the take's Parent binding was found");
        rig.app.open_project(dir.to_path_buf()).expect("opens");
        let take = rig.app.tracks.iter().find(|t| t.is_take_track()).unwrap();
        let bus = rig
            .app
            .tracks
            .iter()
            .find(|t| Some(t.id) == take.linked_to)
            .unwrap();
        assert_eq!(
            take.audio_input.as_ref().map(|b| b.channels),
            bus.audio_input.as_ref().map(|b| b.channels)
        );
        assert_eq!(
            take.audio_input.as_ref().map(|b| b.channels),
            Some(crate::app_inputs::InputChannels::Mono(1))
        );
    });
}

#[test]
fn a_recording_take_track_saves_and_snapshots_the_users_mute() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("take mute", vec![m4()]);
        let _files = TakeFiles(rig.tag.clone());
        let bus = rig.add_input_bus("m4", 1);
        let take = rig.arm_bus(bus);
        // The user unmutes the take track (it plays its takes); a take then records on it.
        rig.track(take).muted = false;
        rig.app.push_mutes_to_engine();
        rig.advance(4);
        rig.record_from_stopped();
        assert!(rig.app.takes.active_takes.contains_key(&take));
        rig.app.push_mutes_to_engine();
        assert!(!rig.track(take).muted, "the user's Mute is not touched");
        assert!(rig.track(take).effective_muted(), "but it records silent");
        assert!(
            !rig.app.plays_takes(bus),
            "and the Bus passes the live input through"
        );

        // A checkpoint taken mid-take holds the user's value: undoing to it does not bring
        // back a forced Mute.
        rig.app.push_app_undo();
        let dir = TestDir::new("slimphonic-take-mute");
        rig.app.save.home = crate::app_state::ProjectHome::Saved(dir.to_path_buf());
        rig.app
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("saves mid-take");
        let saved = crate::project::pieces::read_pieces(&dir, &mut Default::default());
        let saved = saved.expect("reads back");
        let saved_take = saved.sounds.iter().find(|t| t.id == take).expect("saved");
        assert!(!saved_take.muted, "the file holds the user's Mute");
        rig.track(take).muted = true;
        rig.app.undo();
        assert!(
            !rig.track(take).muted,
            "the checkpoint holds the user's value"
        );

        // A click on M mid-take is the user's and survives the take's end.
        rig.track(take).muted = true;
        rig.advance(30);
        rig.stop();
        assert!(rig.track(take).muted, "the click is not overwritten");
    });
}

#[test]
fn an_audio_take_records_the_parents_port() {
    let mut rig = Rig::new("parent port", vec![m4()]);
    let bus = rig.add_input_bus("m4", 1);
    let take = rig.arm_bus(bus);
    assert_eq!(
        rig.inputs.devices_opened(),
        1,
        "the take track taps the Bus's device"
    );
    rig.advance(4);
    rig.record_from_stopped();
    assert!(rig.app.takes.active_takes.contains_key(&take));
    assert!(
        !rig.app.takes.active_takes.contains_key(&bus),
        "the Bus never records"
    );
    rig.advance(60);
    rig.stop();
    let stamps = rig.stamps();
    let (start, stop) = (heard_start(&stamps), heard_stop(&stamps));
    assert!(rig.track(bus).sample_instances.is_empty());
    let device = rig.device("m4");
    let (_, samples) = rig.take(take);
    assert_eq!(samples.len() as u64, stop - start);
    assert!(
        samples
            .iter()
            .enumerate()
            .all(|(k, &s)| s == ramp_at(device, start + k as u64)),
        "the frames of the Bus's own device input"
    );
}

#[test]
fn unmuting_the_take_track_drains_the_live_input() {
    let mut rig = Rig::new("drain", vec![m4()]);
    let bus = rig.add_input_bus("m4", 1);
    let take = rig.arm_bus(bus);
    rig.advance(20);
    assert!(
        rig.output_peak() > 0.0,
        "muted take track: the Bus passes the input"
    );
    rig.track(take).muted = false;
    rig.app.push_mutes_to_engine();
    assert!(rig
        .app
        .tracks
        .iter()
        .find(|t| t.id == bus)
        .unwrap()
        .track
        .drains_monitor());
    rig.advance(6);
    assert_eq!(
        rig.output_peak(),
        0.0,
        "unmuted: the Bus plays the takes, not the input"
    );
    rig.track(take).muted = true;
    rig.app.push_mutes_to_engine();
    rig.advance(6);
    assert!(rig.output_peak() > 0.0, "muted again: the input mixes in");
}

#[test]
fn recording_silences_the_take_track_without_touching_its_mute() {
    let mut rig = Rig::new("forced mute", vec![m4()]);
    let bus = rig.add_input_bus("m4", 1);
    let take = rig.arm_bus(bus);
    rig.track(take).muted = false;
    rig.app.push_mutes_to_engine();
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(10);
    rig.app.push_mutes_to_engine();
    assert!(
        rig.track(take).effective_muted(),
        "silent while the take runs"
    );
    assert!(!rig.track(take).muted, "the user's Mute is not touched");
    rig.advance(2);
    assert!(rig.track(take).effective_muted(), "and kept so");
    // The input's monitor fills again after the drain.
    rig.advance(6);
    assert!(rig.output_peak() > 0.0, "and the Bus passes the live input");
    rig.stop();
    let _ = rig.take(take);
    rig.app.push_mutes_to_engine();
    assert!(!rig.track(take).muted, "its own Mute is as it was");
    assert!(!rig.track(take).effective_muted(), "and it plays again");
}

#[test]
fn changing_an_input_bus_to_an_output_bus_deletes_its_take_track() {
    use crate::app_bus_hardware::HardwareKind;
    use crate::ui::bus_window::BusAction;
    let mut rig = Rig::new("unlink", vec![m4()]);
    let bus = rig.add_input_bus("m4", 1);
    let take = rig.arm_bus(bus);
    rig.app
        .apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Output)));
    assert!(
        rig.app.tracks.iter().all(|t| t.id != take),
        "the role went, so the take track did"
    );
    assert_eq!(
        crate::track_hierarchy::check_invariants(&rig.app.tracks),
        Ok(())
    );
}

// The export's real-time pass (External Hardware U8).

/// Removes the take files a test left in the temp dir, however it ends.
struct TakeFiles(String);

impl Drop for TakeFiles {
    fn drop(&mut self) {
        let Ok(dir) = std::fs::read_dir(std::env::temp_dir()) else {
            return;
        };
        for entry in dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("Align ") && name.contains(&self.0) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

fn take_files(tag: &str) -> usize {
    std::fs::read_dir(std::env::temp_dir()).map_or(0, |dir| {
        dir.flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with("Align ") && name.contains(tag)
            })
            .count()
    })
}

/// What the project holds that the pass must leave as it was.
#[derive(Debug, PartialEq)]
struct Picture {
    tracks: Vec<(u64, bool, usize, ArmState)>,
    library: usize,
    undo_steps: usize,
    take_files: usize,
}

impl Rig {
    fn picture(&self, tag: &str) -> Picture {
        Picture {
            tracks: self
                .app
                .tracks
                .iter()
                .map(|t| {
                    let arm = t.audio_input.as_ref().map_or(ArmState::Off, |b| b.arm);
                    (t.id, t.muted, t.sample_instances.len(), arm)
                })
                .collect(),
            library: self.app.sample_library.len(),
            undo_steps: self.app.undo.undo_stack.len(),
            take_files: take_files(tag),
        }
    }

    /// An Input Bus on a sine device, armed (so its take track exists) over a two-beat range,
    /// and the Export dialog open on it writing one float WAV into `out`.
    fn export_setup(&mut self, out: &std::path::Path) -> (u64, u64) {
        let bus = self.add_input_bus("m4", 1);
        let take = self.arm_bus(bus);
        set_range(self, 0.0, 2.0);
        self.advance(4);
        self.app.open_export_dialog();
        let dlg = self.app.export_dialog.as_mut().unwrap();
        dlg.choices.lit = [true, false, false, false];
        dlg.choices.depth[0] = crate::export_pipeline::ExportFormat::Wav32f;
        dlg.choices.tail = crate::audio::TailMode::Cut;
        dlg.choices.high_quality = false;
        dlg.choices.folder = Some(out.to_path_buf());
        dlg.choices.name = "hardware".to_string();
        (bus, take)
    }

    /// Export clicked; runs the real-time pass block by block, then the render to its end.
    /// Returns the master file's samples.
    fn run_export(&mut self) -> Vec<f32> {
        self.run_export_with(|_| {})
    }

    /// `run_export`, with `each_frame` run after every frame of the real-time pass.
    fn run_export_with(&mut self, mut each_frame: impl FnMut(&mut Rig)) -> Vec<f32> {
        use crate::ui::export_ui::Stage;
        let mut dlg = self.app.export_dialog.take().unwrap();
        let info = self.app.export_context();
        self.app.begin_export_from(&mut dlg, &info);
        self.app.export_dialog = Some(dlg);
        let started = std::time::Instant::now();
        while matches!(
            self.app.export_dialog.as_ref().unwrap().stage,
            Stage::RealTime(_)
        ) {
            assert!(started.elapsed().as_secs() < 60, "the pass never ended");
            self.advance(1);
            self.app.poll_pending_input_connects();
            self.app.push_mutes_to_engine();
            self.app.poll_export();
            each_frame(self);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        while self.app.export_dialog.as_ref().unwrap().is_running() {
            assert!(started.elapsed().as_secs() < 120, "the export never ended");
            self.app.poll_export();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let dlg = self.app.export_dialog.as_ref().unwrap();
        let Stage::Done(report) = &dlg.stage else {
            panic!("not done: {:?}", dlg.notice);
        };
        let path = report.result.as_ref().expect("a result").files[0]
            .path
            .clone();
        audio_decode::decode_audio_file(&path)
            .expect("the file reads")
            .samples
    }
}

fn sine_m4() -> Device {
    Device {
        sine_hz: Some(440.0),
        ..m4()
    }
}

/// The pass runs on through the range end to its stop beat with the song's loop off, and puts
/// the loop back.
#[test]
fn the_real_time_pass_does_not_wrap_at_the_loop_range() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export nowrap", vec![sine_m4()]);
        let _files = TakeFiles(rig.tag.clone());
        let out = TestDir::new("slimphonic-eh-nowrap");
        let (_, take) = rig.export_setup(&out);
        let range = rig.app.song_loop.active().expect("a loop range");
        let (mut wraps, mut writer) = (0, None);
        let _ = rig.run_export_with(|rig| {
            wraps = wraps.max(rig.engine().pass_stamps().wraps);
            if let Some(t) = rig.app.takes.active_takes.get(&take) {
                writer = Some(t.writer.clone());
            }
        });
        assert_eq!(wraps, 0, "the transport ran on");
        // The writer thread runs behind the pass: only after it has joined is the count final.
        let writer = writer.expect("the take was recording");
        writer.stop_and_join();
        let frames = writer.frames_written();
        assert!(
            frames > 2 * 24_000 - 1_000,
            "range plus tail: {frames} frames"
        );
        assert_eq!(rig.app.song_loop.active(), Some(range), "the loop is back");
    });
}

#[test]
fn the_real_time_pass_leaves_the_project_unchanged() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export pass", vec![sine_m4()]);
        let _files = TakeFiles(rig.tag.clone());
        let out = TestDir::new("slimphonic-eh-u8-unchanged");
        let (bus, take) = rig.export_setup(&out);
        // The user's own Mute on the take track must come back.
        rig.track(take).muted = false;
        rig.app.push_mutes_to_engine();
        let tag = rig.tag.clone();
        let before = rig.picture(&tag);
        let _ = rig.run_export();
        // The Bus shows its take track's arm again on the next frame.
        rig.app.push_mutes_to_engine();
        assert_eq!(rig.picture(&tag), before);
        assert!(!rig.track(take).muted, "its own Mute is back");
        assert!(rig.app.takes.active_takes.is_empty());

        // A Bus with no take track gets one for the pass only, and no undo step stays.
        rig.app.take_track_idx(bus).expect("still there");
        let bare = rig.add_input_bus("m4", 0);
        assert!(rig.app.take_track_idx(bare).is_none());
        rig.app.export_dialog = None;
        rig.app.open_export_dialog();
        let dlg = rig.app.export_dialog.as_mut().unwrap();
        dlg.choices.lit = [true, false, false, false];
        dlg.choices.tail = crate::audio::TailMode::Cut;
        dlg.choices.high_quality = false;
        dlg.choices.folder = Some(out.to_path_buf());
        dlg.choices.name = "bare".to_string();
        let (tracks, undo) = (rig.app.tracks.len(), rig.app.undo.undo_stack.len());
        let _ = rig.run_export();
        assert!(
            rig.app.take_track_idx(bare).is_none(),
            "its take track is gone"
        );
        assert_eq!(rig.app.tracks.len(), tracks);
        assert_eq!(rig.app.undo.undo_stack.len(), undo);
        assert!(
            rig.app.take_track_idx(bus).is_some(),
            "the earlier one stays"
        );
    });
}

/// With 50 steps in the history, where every step the pass makes drops the oldest, the take
/// track the pass made for a bare Input Bus still leaves no step behind.
#[test]
fn the_real_time_pass_leaves_no_step_in_a_full_history() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export full history", vec![sine_m4()]);
        let _files = TakeFiles(rig.tag.clone());
        let out = TestDir::new("slimphonic-eh-u8-full_history");
        rig.export_setup(&out);
        let bare = rig.add_input_bus("m4", 0);
        rig.app.export_dialog = None;
        rig.app.open_export_dialog();
        let dlg = rig.app.export_dialog.as_mut().unwrap();
        dlg.choices.lit = [true, false, false, false];
        dlg.choices.tail = crate::audio::TailMode::Cut;
        dlg.choices.high_quality = false;
        dlg.choices.folder = Some(out.to_path_buf());
        dlg.choices.name = "full".to_string();
        for _ in 0..50 {
            rig.app.push_app_undo();
        }
        let tracks = rig.app.tracks.len();
        let _ = rig.run_export();
        assert!(rig.app.take_track_idx(bare).is_none());
        rig.app.undo();
        assert!(
            rig.app.take_track_idx(bare).is_none(),
            "no undo brings the pass's take track back"
        );
        assert_eq!(rig.app.tracks.len(), tracks);
    });
}

#[test]
fn the_export_pass_still_forces_silence() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export silence", vec![sine_m4()]);
        let _files = TakeFiles(rig.tag.clone());
        let out = TestDir::new("slimphonic-eh-u8-silence");
        let (_, take) = rig.export_setup(&out);
        rig.track(take).muted = false;
        let mut silent_while_recording = false;
        let _ = rig.run_export_with(|rig| {
            let recording = rig.app.takes.active_takes.contains_key(&take);
            let t = rig.track(take);
            silent_while_recording |= recording && t.muted && t.effective_muted();
        });
        assert!(
            silent_while_recording,
            "the pass records the take track muted"
        );
        assert!(!rig.track(take).muted, "and puts the user's Mute back");
    });
}

#[test]
fn the_offline_pass_plays_the_new_takes() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export plays", vec![sine_m4()]);
        let _files = TakeFiles(rig.tag.clone());
        let out = TestDir::new("slimphonic-eh-u8-plays");
        rig.export_setup(&out);
        let samples = rig.run_export();
        let peak = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.2, "the hardware's sine is in the file: {peak}");
        let frames = samples.len() / 2;
        let loud = samples
            .chunks(2)
            .skip(frames / 4)
            .take(frames / 2)
            .filter(|f| f[0].abs() > 0.05)
            .count();
        assert!(
            loud > frames / 8,
            "it fills the middle of the range: {loud}"
        );
        let status = rig.app.status.text().unwrap_or_default().to_string();
        assert!(
            status.starts_with("Exported with external hardware (real-time pass"),
            "{status}"
        );
    });
}

#[test]
fn unticked_renders_today_with_the_warning() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export unticked", vec![sine_m4()]);
        let _files = TakeFiles(rig.tag.clone());
        let out = TestDir::new("slimphonic-eh-u8-unticked");
        let (_, take) = rig.export_setup(&out);
        assert!(rig.app.export_context().live_hardware);
        rig.app
            .export_dialog
            .as_mut()
            .unwrap()
            .choices
            .real_time_first = false;
        let before = rig.picture(&rig.tag.clone());
        let samples = rig.run_export();
        let peak = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert_eq!(
            peak, 0.0,
            "no hardware in the file: the offline render has no inputs"
        );
        assert_eq!(rig.picture(&rig.tag.clone()), before, "no pass ran");
        assert!(rig.track(take).muted);
    });
}

#[cfg(target_os = "linux")]
mod jack_live;

/// Frames at `ui_time` until the listing a dead capture asked for has landed and any connect
/// it led to has finished.
fn frames_until_listing_settles(rig: &mut Rig) {
    for _ in 0..2500 {
        rig.app.poll_input_sources();
        rig.app.poll_pending_input_connects();
        rig.advance(1);
        if rig.app.input_sources_rx.is_none() && rig.app.pending_input_connects.is_empty() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("the listing never settled");
}

#[test]
fn a_capture_that_dies_and_whose_source_is_listed_again_reconnects_without_a_rebind() {
    let mut rig = Rig::new("revive", vec![m4()]);
    let track = rig.add_track("m4", 0);
    let idx = rig.app.tracks.iter().position(|t| t.id == track).unwrap();
    let old = rig.app.tracks[idx].track.input_capture().unwrap();
    rig.inputs.set_listed("m4", false);
    assert!(rig.inputs.kill("m4"));
    assert!(!old.is_alive());
    rig.app.ui_time = 10.0;
    frames_until_listing_settles(&mut rig);
    assert!(
        !rig.app.tracks[idx]
            .track
            .input_capture()
            .is_some_and(|c| c.is_alive()),
        "the source is still gone"
    );
    rig.inputs.set_listed("m4", true);
    rig.app.ui_time = 20.0;
    frames_until_listing_settles(&mut rig);
    assert!(wait_for_capture(&mut rig, idx));
    let revived = rig.app.tracks[idx].track.input_capture().unwrap();
    assert!(revived.is_alive());
    assert!(!Arc::ptr_eq(&old, &revived), "a new capture was opened");
}

#[test]
fn a_take_on_a_capture_that_dies_is_placed_when_the_input_is_opened_again() {
    let mut rig = Rig::new("revive take", vec![m4()]);
    let track = rig.add_track("m4", 0);
    rig.advance(4);
    rig.record_from_stopped();
    rig.advance(20);
    assert!(rig.inputs.kill("m4"));
    rig.app.ui_time = 10.0;
    frames_until_listing_settles(&mut rig);
    rig.stop();
    // The one cut off, from where it began.
    let (start, samples) = rig.take(track);
    assert!(start < 0.1 && !samples.is_empty(), "{start}");
}

#[test]
fn a_dead_capture_whose_source_stays_absent_is_left_alone_and_listing_is_throttled() {
    let mut rig = Rig::new("absent", vec![m4()]);
    let track = rig.add_track("m4", 0);
    let idx = rig.app.tracks.iter().position(|t| t.id == track).unwrap();
    rig.inputs.set_listed("m4", false);
    assert!(rig.inputs.kill("m4"));
    rig.app.ui_time = 10.0;
    frames_until_listing_settles(&mut rig);
    let listed = rig.inputs.listings();
    rig.app.ui_time = 10.5;
    frames_until_listing_settles(&mut rig);
    assert_eq!(
        rig.inputs.listings(),
        listed,
        "no new listing within the interval"
    );
    rig.app.ui_time = 10.0 + PORT_LIST_LIFETIME;
    frames_until_listing_settles(&mut rig);
    assert_eq!(
        rig.inputs.listings(),
        listed + 1,
        "one listing per interval"
    );
    assert!(rig.app.pending_input_connects.is_empty());
    assert!(!rig.app.tracks[idx]
        .track
        .input_capture()
        .unwrap()
        .is_alive());
}

#[test]
fn a_connect_overtaken_by_another_pick_or_a_disconnect_does_not_land() {
    let mut rig = Rig::new("overtaken", vec![m4(), mic()]);
    let (a, b) = (rig.devices[0].id, rig.devices[1].id);
    for disconnect in [false, true] {
        let idx = rig.app.add_track(crate::InstrumentKind::Recording);
        // Back to the first pick: it is not connected twice.
        for device in [a, b, a] {
            let source = rig.inputs.source(device);
            rig.app
                .connect_track_input(idx, &source, "In", InputChannels::Mono(0));
        }
        assert_eq!(rig.app.pending_input_connects.len(), 1);
        if disconnect {
            rig.app.disconnect_track_input(idx);
        }
        frames_until_listing_settles(&mut rig);
        let capture = rig.app.tracks[idx].track.input_capture();
        if disconnect {
            assert!(capture.is_none(), "nothing is bound, nothing is opened");
        } else {
            let capture = capture.expect("the last pick connected");
            assert!(rig.inputs.kill(a));
            assert!(!capture.is_alive(), "it records the device the track names");
        }
    }
}

#[test]
fn undo_and_redo_of_a_bus_port_take_its_take_track_to_that_device() {
    use crate::app_bus_hardware::PortPick;
    use crate::ui::bus_window::BusAction;

    let mut rig = Rig::new("take follows", vec![m4(), mic()]);
    let bus = rig.add_input_bus("m4", 0);
    rig.app.ensure_child_track(bus).unwrap();
    frames_until_listing_settles(&mut rig);
    rig.app.input_sources.push(rig.inputs.source("mic"));
    let mic = PortPick::Audio {
        device: "mic".into(),
        ports: vec!["Input 1".into()],
    };
    rig.app.apply_bus_action(bus, BusAction::SetPort(Some(mic)));
    frames_until_listing_settles(&mut rig);

    for (redo, device) in [(false, "m4"), (true, "mic")] {
        if redo {
            rig.app.redo();
        } else {
            rig.app.undo();
        }
        frames_until_listing_settles(&mut rig);
        let take = rig.app.take_track_idx(bus).unwrap();
        assert!(wait_for_capture(&mut rig, take));
        let capture = rig.app.tracks[take].track.input_capture().unwrap();
        assert!(rig.inputs.kill(device));
        assert!(!capture.is_alive(), "the take track records {device}");
    }
}

#[test]
fn a_bound_input_that_never_opened_connects_once_its_device_takes_it_and_says_so_once() {
    let mut rig = Rig::new("never opened", vec![m4()]);
    let track = rig.add_track("m4", 0);
    let idx = rig.app.tracks.iter().position(|t| t.id == track).unwrap();
    // Listed but refusing, as a device not yet ready.
    rig.inputs.set_refusing("m4", true);
    rig.app.release_track_input(track);
    rig.app.reconnect_track_input(idx);
    rig.app.ui_time = 10.0;
    frames_until_listing_settles(&mut rig);
    // An error, as an info line would not replace the connect's error yet.
    rig.app.status.error("quiet");
    for round in 2..5 {
        rig.app.ui_time = 10.0 * f64::from(round);
        frames_until_listing_settles(&mut rig);
        assert_eq!(rig.app.status.text(), Some("quiet"), "round {round}");
    }
    rig.inputs.set_refusing("m4", false);
    rig.app.ui_time = 100.0;
    frames_until_listing_settles(&mut rig);
    assert!(wait_for_capture(&mut rig, idx));
}

#[test]
fn a_pick_that_refuses_lets_go_of_the_old_device_and_is_retried() {
    let mut rig = Rig::new("refusing pick", vec![m4(), mic()]);
    let track = rig.add_track("m4", 0);
    let idx = rig.app.tracks.iter().position(|t| t.id == track).unwrap();
    rig.inputs.set_refusing("mic", true);
    let source = rig.inputs.source("mic");
    rig.app
        .connect_track_input(idx, &source, "In", InputChannels::Mono(0));
    rig.app.ui_time = 10.0;
    frames_until_listing_settles(&mut rig);
    assert!(rig.app.tracks[idx].track.input_capture().is_none());
    rig.inputs.set_refusing("mic", false);
    rig.app.ui_time = 20.0;
    frames_until_listing_settles(&mut rig);
    assert!(wait_for_capture(&mut rig, idx));
    let capture = rig.app.tracks[idx].track.input_capture().unwrap();
    assert!(rig.inputs.kill("mic"));
    assert!(!capture.is_alive(), "it records the device the track names");
}

#[test]
fn a_track_with_a_pending_connect_is_not_revived_twice() {
    let mut rig = Rig::new("pending", vec![m4()]);
    let track = rig.add_track("m4", 0);
    let idx = rig.app.tracks.iter().position(|t| t.id == track).unwrap();
    assert!(rig.inputs.kill("m4"));
    let waiting = |rig: &Rig| rig.app.waiting_source(&rig.app.tracks[idx]);
    assert!(waiting(&rig).is_some());
    rig.app.reconnect_track_input(idx);
    assert!(!rig.app.pending_input_connects.is_empty());
    assert!(
        waiting(&rig).is_none(),
        "the connect in flight is the revival"
    );
    assert!(wait_for_capture(&mut rig, idx));
}

const TRIM_RATE: u32 = 16_000;
const TRIM_BLOCK: usize = 1024;
const CLICK_PERIOD: u64 = 8_000;

/// A take recorded at `TRIM_RATE` while the phase lock's trim follows `schedule` (`(seconds
/// into the take, trim)`, the first at 0), the way `advance_take_timing` and the Stop path
/// see it: the app's `follow_trim` set, the device recording the clicks as that trim leaves
/// them. With `follow`, the session is in Follow MIDI clock (the trim's other source).
struct TrimmedTake {
    samples: Vec<f32>,
    /// The take's first and last output frame, and its click train.
    start: u64,
    stop: u64,
    train: ClickTrain,
    /// The clip's pinned length in beats and the tempo it was made at.
    length_beats: f32,
    bpm: f32,
    drift_ppm: Option<f64>,
}

fn trimmed_take(tag: &str, schedule: &[(f64, f64)], seconds: u64, follow: bool) -> TrimmedTake {
    let mut device = m4();
    device.channels = 1;
    let mut rig = Rig::with_rate(tag, vec![device], TRIM_RATE, TRIM_BLOCK);
    let track = rig.add_track("m4", 0);
    if follow {
        rig.app.midi_sync = crate::midi_sync::MidiSync::new(crate::midi_sync::MidiSyncSettings {
            mode: crate::midi_sync::SyncMode::FollowClock,
            ..Default::default()
        });
        rig.app.tempo_row.from_outside = true;
    }
    rig.app.tempo_bpm = 120.0;
    rig.advance(TRIM_RATE as usize * 3 / TRIM_BLOCK);
    let w0 = rig.out_frames;
    rig.app.tempo_row.follow_trim = schedule[0].1;
    let mut train = ClickTrain {
        period: CLICK_PERIOD,
        steps: vec![(w0, schedule[0].1)],
    };
    rig.devices[0].clicks = Some(train.clone());
    rig.record_from_stopped();
    let blocks = seconds as usize * TRIM_RATE as usize / TRIM_BLOCK;
    let mut ahead = schedule[1..].iter().peekable();
    for block in 0..blocks {
        let second = (block * TRIM_BLOCK) as f64 / TRIM_RATE as f64;
        if let Some(&(_, trim)) = ahead.next_if(|s| s.0 <= second) {
            rig.app.tempo_row.follow_trim = trim;
            // The app notes it at the end of the block it sees next.
            train.steps.push((rig.out_frames + TRIM_BLOCK as u64, trim));
            rig.devices[0].clicks = Some(train.clone());
        }
        rig.advance(1);
        // The test runs far faster than real time: let the writer keep up.
        if block % 64 == 0 {
            let played = rig.out_frames - rig.stamps().play_start_frame;
            while rig
                .app
                .takes
                .active_takes
                .values()
                .any(|t| t.writer.frames_written() + 5 * (TRIM_RATE as u64) < played)
            {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
    let drift = rig.stop_and_wait(std::time::Duration::from_secs(600))[&track];
    let stamps = rig.stamps();
    let (start, stop) = (heard_start(&stamps), heard_stop(&stamps));
    let instance = rig
        .app
        .tracks
        .iter()
        .find(|t| t.id == track)
        .unwrap()
        .sample_instances[0]
        .placement
        .length;
    let crate::clip_placement::PlacementLength::Pinned(length_beats) = instance else {
        panic!("a take is pinned");
    };
    let bpm = rig.app.played_bpm();
    let (_, samples) = rig.take(track);
    TrimmedTake {
        samples,
        start,
        stop,
        train,
        length_beats,
        bpm,
        drift_ppm: drift,
    }
}

impl TrimmedTake {
    /// The take's length in the project, in frames, worked out from the steps.
    fn project_frames(&self) -> f64 {
        self.train.project_at(self.stop as f64) - self.train.project_at(self.start as f64)
    }

    /// How far the clicks nearest the first one, each third and the end sit from their
    /// project-grid frames in the file, in frames.
    fn grid_errors(&self) -> Vec<f64> {
        let first_line = self.train.project_at(self.start as f64) / CLICK_PERIOD as f64;
        let lines = self.project_frames() / CLICK_PERIOD as f64;
        let k = |f: f64| {
            (first_line + lines * f)
                .floor()
                .max(first_line.ceil() + 1.0)
        };
        let x = &self.samples;
        [0.0, 1.0 / 3.0, 2.0 / 3.0, 0.999]
            .into_iter()
            .map(|f| {
                let line = k(f);
                let at = line * CLICK_PERIOD as f64 - self.train.project_at(self.start as f64);
                let (lo, hi) = ((at as usize).saturating_sub(3).max(1), at as usize + 3);
                let peak = (lo..=hi.min(x.len() - 2))
                    .max_by(|&a, &b| x[a].abs().total_cmp(&x[b].abs()))
                    .unwrap();
                let (a, b, c) = (x[peak - 1] as f64, x[peak] as f64, x[peak + 1] as f64);
                peak as f64 + 0.5 * (a - c) / (a - 2.0 * b + c) - at
            })
            .collect()
    }

    fn assert_on_the_project_grid(&self) {
        let expected = self.project_frames();
        assert!(
            (self.samples.len() as f64 - expected).abs() <= 1.0,
            "{} frames for {expected} frames of project time",
            self.samples.len()
        );
        let errors = self.grid_errors();
        assert!(errors.iter().all(|e| e.abs() <= 1.0), "{errors:?}");
        assert_eq!(self.drift_ppm, None, "the trim is not the device's drift");
    }
}

/// 5 minutes under a constant +100 ppm trim (Ableton Link's lock or Follow MIDI clock's:
/// the same field): the song ran faster than the output, so the take holds 480 more frames
/// of project time than the device recorded, and its clicks sit on the grid start to end.
#[test]
fn a_take_under_a_constant_positive_trim_is_stretched_onto_the_project_grid() {
    let take = trimmed_take("trim plus", &[(0.0, 100e-6)], 300, false);
    assert!(take.project_frames() > (take.stop - take.start) as f64 + 400.0);
    take.assert_on_the_project_grid();
}

#[test]
fn a_take_under_a_constant_negative_trim_is_shrunk_onto_the_project_grid() {
    let take = trimmed_take("trim minus", &[(0.0, -80e-6)], 300, false);
    assert!(take.project_frames() < (take.stop - take.start) as f64 - 300.0);
    take.assert_on_the_project_grid();
}

#[test]
fn a_take_under_a_trim_that_changes_stays_on_the_grid_at_every_third() {
    let schedule = [(0.0, 0.0), (100.0, 200e-6), (200.0, -100e-6)];
    trimmed_take("trim steps", &schedule, 300, false).assert_on_the_project_grid();
}

/// N1a: Follow MIDI clock's lock corrects its takes too, and the clip's pinned length is the
/// corrected file's at the tempo project time runs at, not the trimmed one.
#[test]
fn a_take_under_follow_midi_clock_is_corrected_and_its_clip_follows_the_file() {
    let take = trimmed_take("trim follow", &[(0.0, 150e-6)], 120, true);
    take.assert_on_the_project_grid();
    let expected = take.samples.len() as f32 / TRIM_RATE as f32 * take.bpm / 60.0;
    assert!(
        (take.length_beats - expected).abs() < 1e-4,
        "{} beats for a file of {expected}",
        take.length_beats
    );
}

/// No trim: the take is the plain cut, sample for sample, and nothing was resampled.
#[test]
fn a_take_recorded_with_no_trim_is_the_plain_cut_untouched() {
    let take = trimmed_take("trim none", &[(0.0, 0.0)], 60, false);
    assert_eq!(take.samples.len() as u64, take.stop - take.start);
    let plain: Vec<f32> = (0..take.samples.len() as u64)
        .map(|k| f32::from(take.train.click_at((take.start + k) as i64)))
        .collect();
    assert!(take.samples == plain, "a sample moved");
    assert_eq!(take.drift_ppm, None);
}
