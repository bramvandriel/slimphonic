use super::*;
use crate::{InstrumentKind, SlimphonicApp};
use pitch_detect::Reading;
use std::time::{Duration, Instant};
use test_tmp::TestDir;

const RATE: u32 = 48_000;

/// A second of A3 with five partials.
fn tone(dir: &TestDir) -> PathBuf {
    let sample = |i: u32| {
        let turns = 220.0 * i as f32 / RATE as f32;
        let partial = |k: u8| (std::f32::consts::TAU * turns * f32::from(k)).sin() / f32::from(k);
        0.2 * (1..=5).map(partial).sum::<f32>()
    };
    let path = dir.join("tone.wav");
    let mono: Vec<f32> = (0..RATE).map(sample).collect();
    wav_writer::write_wav_f32(&path, 1, RATE, &mono).unwrap();
    path
}

fn settle(table: &mut SampleAnalyses) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !table.poll() {
        assert!(Instant::now() < deadline, "no analysis landed");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_wanted_file_gets_its_areas_once() {
    let dir = TestDir::new("sample_analysis_once");
    let path = tone(&dir);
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
    let path = tone(&dir);
    let mut table = SampleAnalyses::default();
    table.want(&HashSet::from([path.as_path()]), None);
    let (_, stop) = table.running.clone().unwrap();
    table.want(&HashSet::new(), None);
    assert_eq!(table.of(&path), Analysis::Unknown);
    let stopped = Err(audio_decode::DECODE_CANCELLED.to_string());
    assert_eq!(analyse_file(&path, &stop), stopped);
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
        assert_eq!(table.running.unwrap().0, first);
    }
}

#[test]
fn the_app_wants_a_sample_once_it_has_its_overview_and_nothing_while_a_take_records() {
    let dir = TestDir::new("sample_analysis_app");
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(InstrumentKind::Sample);
    app.create_sample_instance(idx, &tone(&dir), 0.0);
    let path = app.sample_library[0].path.clone();
    let wanted = |app: &mut SlimphonicApp| {
        app.poll_sample_analyses();
        app.tracks_view.sample_analyses.of(&path) != Analysis::Unknown
    };
    assert!(!wanted(&mut app), "no overview yet");
    app.sample_library[0].overview = Some(crate::waveform_overview::WaveformOverview {
        channels: 1,
        buckets_per_second: 1.0,
        buckets: vec![[0.0; 4]],
    });
    assert!(wanted(&mut app));
    app.takes.start_midi_take();
    assert!(!wanted(&mut app), "a take records");
}
