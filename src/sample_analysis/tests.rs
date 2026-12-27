use super::*;
use crate::{InstrumentKind, SlimphonicApp};
use pitch_detect::Reading;
use std::time::{Duration, Instant};
use test_tmp::TestDir;

const RATE: u32 = 48_000;

/// A second of A3 with five partials.
fn tone(dir: &TestDir, name: &str) -> PathBuf {
    let sample = |i: u32| {
        let turns = 220.0 * i as f32 / RATE as f32;
        let partial = |k: u8| (std::f32::consts::TAU * turns * f32::from(k)).sin() / f32::from(k);
        0.2 * (1..=5).map(partial).sum::<f32>()
    };
    let path = dir.join(name);
    let mono: Vec<f32> = (0..RATE).map(sample).collect();
    wav_writer::write_wav_f32(&path, 1, RATE, &mono).unwrap();
    path
}

fn settle(table: &mut SampleAnalyses) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while table.running.is_some() {
        assert!(Instant::now() < deadline, "no reply landed");
        std::thread::sleep(Duration::from_millis(1));
        table.poll();
    }
}

#[test]
fn a_wanted_file_gets_its_areas_once() {
    let dir = TestDir::new("sample_analysis_once");
    let path = tone(&dir, "tone.wav");
    let wanted = HashSet::from([path.as_path()]);
    let mut table = SampleAnalyses::default();
    table.want(&wanted, None);
    assert_eq!(table.of(&path), Analysis::Waiting);
    settle(&mut table);
    let Analysis::Areas(areas) = table.of(&path) else {
        panic!("no areas");
    };
    let readings: Vec<_> = areas.iter().map(|area| area.reading.clone()).collect();
    assert_eq!(readings, [Reading::Note(57)]);
    table.want(&wanted, None);
    assert!(table.running.is_none(), "no second job");
}

#[test]
fn a_file_no_longer_wanted_is_dropped_and_its_running_job_stops() {
    let dir = TestDir::new("sample_analysis_dropped");
    let path = tone(&dir, "tone.wav");
    let mut table = SampleAnalyses::default();
    table.want(&HashSet::from([path.as_path()]), None);
    let job = table.running.clone().unwrap();
    table.want(&HashSet::new(), None);
    assert_eq!(table.of(&path), Analysis::Unknown);
    let stopped = Err(audio_decode::DECODE_CANCELLED.to_string());
    assert_eq!(analyse_file(&path, &job.stop), stopped);
}

#[test]
fn a_missing_file_fails_once_and_is_not_asked_again() {
    let missing = Path::new("no such folder/no such sample.wav");
    let wanted = HashSet::from([missing]);
    let mut table = SampleAnalyses::default();
    table.want(&wanted, None);
    settle(&mut table);
    table.want(&wanted, None);
    assert_eq!(table.of(missing), Analysis::Unknown);
    assert!(table.running.is_none(), "not asked again");
}

#[test]
fn of_the_waiting_files_the_first_wanted_is_analysed_first() {
    // Enough of them that a set's chance order cannot pass.
    let files = ["a", "b", "c", "d", "e", "f"].map(Path::new);
    for first in files {
        let mut table = SampleAnalyses::default();
        table.want(&HashSet::from(files), Some(first));
        assert_eq!(table.running.unwrap().path, first);
    }
}

#[test]
fn the_app_wants_a_sample_once_it_has_its_overview_and_a_take_only_pauses_the_table() {
    use Analysis::{Areas, Unknown, Waiting};
    let dir = TestDir::new("sample_analysis_app");
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(InstrumentKind::Sample);
    for name in ["a.wav", "b.wav"] {
        app.create_sample_instance(idx, &tone(&dir, name), 0.0);
    }
    let paths = [0, 1].map(|i| app.sample_library[i].path.clone());
    let frame = |app: &mut SlimphonicApp| {
        app.poll_sample_analyses();
        paths.each_ref().map(|p| app.sample_files.analyses.of(p))
    };
    let overview = crate::waveform_overview::WaveformOverview {
        channels: 1,
        buckets_per_second: 1.0,
        buckets: vec![[0.0; 4]],
    };
    app.sample_library[0].overview = Some(overview.clone());
    assert_eq!(frame(&mut app), [Waiting, Unknown]);
    settle(&mut app.sample_files.analyses);
    // Answers only once stopped, so the take always finds the job running.
    let held = WorkerThread::spawn("held", |requests, replies| {
        while let Ok(Request { stop, .. }) = requests.recv() {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
            let _ = replies.send(Err(audio_decode::DECODE_CANCELLED.to_string()));
        }
    });
    app.sample_files.analyses.worker = Some(held);
    app.sample_library[1].overview = Some(overview);
    let before = frame(&mut app);
    assert!(matches!(before, [Areas(_), Waiting]), "{before:?}");
    app.takes.start_midi_take();
    frame(&mut app);
    settle(&mut app.sample_files.analyses);
    assert_eq!(frame(&mut app), before, "a take records");
    assert!(app.sample_files.analyses.running.is_none(), "paused");
    app.takes.midi_takes.clear();
    app.sample_files.analyses.worker = None;
    frame(&mut app);
    settle(&mut app.sample_files.analyses);
    assert!(matches!(frame(&mut app), [Areas(_), Areas(_)]));
}
