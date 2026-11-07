//! The JACK input backend against a running server (`SLIMPHONIC_JACK_LIVE=1`, `--ignored`):
//! the whole app on a `JackBackend` that links nothing to a playback port, so both tests are
//! silent. One records the built-in microphone, the other a software loopback (this client's
//! own output port as the source).

use super::*;
use crate::audio_backend::jack::{ClientKind, JackBackend};

fn live_enabled() -> bool {
    std::env::var("SLIMPHONIC_JACK_LIVE").is_ok_and(|v| v == "1")
}

/// The app on a live JACK engine; removes the files its takes and clicks made when dropped.
struct LiveRig {
    app: SlimphonicApp,
    scratch: Vec<std::path::PathBuf>,
}

impl LiveRig {
    fn new() -> Self {
        crate::rt_priority::allow_realtime_in_this_test_run();
        crate::platform::rt::init_process_limits();
        let backend = JackBackend::new(ClientKind::Smoke, false).expect("a JACK server answers");
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut rig = Self {
            app: SlimphonicApp::new(egui::Context::default(), Some(engine), None),
            scratch: Vec::new(),
        };
        rig.run_for(std::time::Duration::from_millis(1500));
        rig
    }

    /// GUI frames for `time`: the recording pass and the clip schedules, as `update` runs them.
    fn run_for(&mut self, time: std::time::Duration) {
        let end = std::time::Instant::now() + time;
        while std::time::Instant::now() < end {
            self.frame();
        }
    }

    fn frame(&mut self) {
        self.app.publish_clip_schedules();
        self.app.update_recording();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    fn sources(&self) -> Vec<InputSource> {
        self.app.input_backend().list_sources()
    }

    /// A Recording track on `source`'s `channel`, connected and armed; its id.
    fn add_track(&mut self, source: &InputSource, channel: u8, name: &str) -> u64 {
        let idx = self.app.add_track(crate::InstrumentKind::Recording);
        self.app
            .connect_track_input(idx, source, "In", InputChannels::Mono(channel));
        self.app.tracks[idx].name = format!("{name} {}", std::process::id());
        // The input would play back into the loopback it records.
        self.app.tracks[idx].muted = true;
        let id = self.app.tracks[idx].id;
        for _ in 0..2500 {
            self.app.poll_pending_input_connects();
            if self.app.tracks[idx].track.input_capture().is_some() {
                return id;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the input never connected: {:?}", self.app.status_message);
    }

    /// Stops the song and runs until every take is placed.
    fn stop_and_wait(&mut self) {
        self.app.toggle_playback();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !self.app.takes.active_takes.is_empty() {
            assert!(std::time::Instant::now() < end, "the takes never completed");
            self.frame();
        }
    }

    /// The take placed on `track_id`: its samples.
    fn take(&mut self, track_id: u64) -> Vec<f32> {
        let track = self.app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1, "one take placed");
        let sample_id = track.sample_instances[0].sample_id;
        let clip = self
            .app
            .sample_library
            .iter()
            .find(|c| c.id == sample_id)
            .unwrap();
        self.scratch.push(clip.path.clone());
        let bytes = std::fs::read(&clip.path).unwrap();
        bytes[wav_writer::WAV_HEADER_LEN as usize..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect()
    }
}

impl Drop for LiveRig {
    fn drop(&mut self) {
        for path in &self.scratch {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[test]
#[ignore = "needs a JACK server and a microphone; SLIMPHONIC_JACK_LIVE=1"]
fn live_two_tracks_on_the_built_in_mic_give_sample_identical_takes() {
    if !live_enabled() {
        return;
    }
    let mut rig = LiveRig::new();
    let sources = rig.sources();
    println!(
        "[jack live] sources {:?}",
        sources
            .iter()
            .map(|s| (&s.id, s.channels))
            .collect::<Vec<_>>()
    );
    let mic = sources
        .iter()
        .find(|s| !s.id.starts_with("Slimphonic"))
        .expect("the built-in microphone is listed")
        .clone();
    let (a, b) = (
        rig.add_track(&mic, 0, "Mic A"),
        rig.add_track(&mic, 0, "Mic B"),
    );
    rig.run_for(std::time::Duration::from_millis(500));
    rig.app.recording = true;
    rig.app.toggle_playback();
    rig.run_for(std::time::Duration::from_secs(2));
    let clock = rig
        .app
        .takes
        .active_takes
        .values()
        .next()
        .map(|t| t.capture.clock());
    rig.stop_and_wait();
    let (take_a, take_b) = (rig.take(a), rig.take(b));
    let identical = take_a.len() == take_b.len()
        && take_a
            .iter()
            .zip(&take_b)
            .all(|(x, y)| x.to_bits() == y.to_bits());
    let peak = take_a.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    println!(
        "[jack live] mic: {} frames each, sample-identical: {identical}, peak {peak:.5}, \
         input latency {:?} frames",
        take_a.len(),
        clock.map(|c| c.output_clock)
    );
    assert!(take_a.len() > 48_000, "about two seconds recorded");
    assert!(identical, "the two takes differ");
    let losses = rig.app.audio.as_ref().unwrap().dropouts().snapshot();
    println!("[jack live] counters {losses:?}");
}

/// A mono 48 kHz float WAV of `frames` frames of silence with a single 1.0 at `click_at`.
fn write_click(path: &std::path::Path, frames: usize, click_at: usize) {
    let mut samples = vec![0.0f32; frames];
    samples[click_at] = 1.0;
    wav_writer::write_wav_f32(path, 1, 48_000, &samples).unwrap();
}

#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1"]
fn live_a_software_loopback_lands_on_the_grid() {
    if !live_enabled() {
        return;
    }
    const CLICK_AT: usize = 20_000;
    let mut rig = LiveRig::new();
    rig.app.tempo_bpm = 120.0;
    let sources = rig.sources();
    let own = sources
        .iter()
        .find(|s| s.id.starts_with("Slimphonic"))
        .expect("this client's own outputs are listed")
        .clone();
    println!(
        "[jack live] loopback source {:?} ({} ports)",
        own.id, own.channels
    );
    let loop_track = rig.add_track(&own, 0, "Loopback");
    // The click: beat 2 of the song, 24 000 frames per beat at 120 BPM.
    let path = std::env::temp_dir().join(format!("jack-click-{}.wav", std::process::id()));
    write_click(&path, 96_000, CLICK_AT);
    rig.scratch.push(path.clone());
    let sample_idx = rig.app.add_track(crate::InstrumentKind::Sample);
    rig.app
        .create_sample_instance(sample_idx, &path, 2.0)
        .expect("the click is placed");
    rig.app.tracks[sample_idx].sample_instances[0].stretch = crate::clip_mix::ClipStretch::Off;
    // The click's buffer is decoded off the GUI thread.
    rig.run_for(std::time::Duration::from_secs(2));
    let click_song_frame = 2 * 24_000 + CLICK_AT as u64;

    rig.app.recording = true;
    rig.app.toggle_playback();
    rig.run_for(std::time::Duration::from_secs(3));
    let (frame, delta, out_frame) =
        match rig.app.takes.active_takes.get(&loop_track).map(|t| t.start) {
            Some(TakeStart::Begun {
                frame,
                delta: Some(delta),
                out_frame,
            }) => (frame, delta, out_frame),
            other => panic!("the take did not begin: {other:?}"),
        };
    let in_latency = rig
        .app
        .takes
        .active_takes
        .get(&loop_track)
        .and_then(|t| t.capture.clock().output_clock)
        .expect("an input on the output's clock");
    rig.stop_and_wait();
    let samples = rig.take(loop_track);
    let (at, peak) = samples
        .iter()
        .enumerate()
        .fold((0, 0.0f32), |best, (k, v)| {
            if v.abs() > best.1 {
                (k, v.abs())
            } else {
                best
            }
        });
    assert!(peak > 0.1, "the click came back (peak {peak})");
    let measured_offset = at as i64 - click_song_frame as i64;
    // Where the click arrived at the input, against where the engine rendered it.
    let loop_delay = delta + measured_offset;
    println!(
        "[jack live] loopback: input latency {in_latency} frames, output latency {} frames \
         (delta {delta}), take starts at input frame {frame} for output frame {out_frame}; \
         click in the song at frame {click_song_frame}, found in the take at {at}; expected \
         offset 0, measured offset {measured_offset} frames; the real loopback delay is \
         {loop_delay} frames against the reported {delta}",
        delta - i64::from(in_latency),
    );
    let losses = rig.app.audio.as_ref().unwrap().dropouts().snapshot();
    println!("[jack live] counters {losses:?}");
    assert_eq!(measured_offset, 0, "the loopback take is off the grid");
}
