use super::*;
use crate::computer_keyboard::{KeyboardScale, DEFAULT_KEY};
use crate::{InstrumentKind, SlimphonicApp};
use std::time::{Duration, Instant};
use test_tmp::TestDir;

const RATE: u32 = 48_000;

impl SampleAnalyses {
    pub(crate) fn set(&mut self, path: &Path, areas: &[Area]) {
        let found = Analysed {
            areas: areas.into(),
            detector: pitch_detect::DETECTOR_VERSION,
            size: std::fs::metadata(path).map_or(0, |m| m.len()),
        };
        self.files
            .insert(path.to_path_buf(), Analysis::Areas(found));
    }
}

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

pub(super) fn settle(table: &mut SampleAnalyses) {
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
    let names = |table: &SampleAnalyses| -> Vec<String> {
        let names = table.names(&path, 0, Some(DEFAULT_KEY)).into_iter();
        names.map(|area| area.name).collect()
    };
    assert_eq!(names(&table), ["…"]);
    settle(&mut table);
    assert_eq!(names(&table), ["A3"]);
    table.want(&wanted, None);
    assert!(table.running.is_none(), "no second job");
}

#[test]
fn names_are_tuned_and_spelt_by_the_key_unless_too_little_lies_in_its_scale() {
    use Reading::{Chord, Note, Unclear};
    let chord = |root, kind, bass| Chord { root, kind, bass };
    let all = [
        chord(9, Kind::Minor, Some(9)),
        chord(0, Kind::Major, Some(9)),
        chord(7, Kind::Dominant7, None),
        chord(0, Kind::Power, None),
        Note(57),
        Unclear,
    ];
    let whole_tone = (2, KeyboardScale::WholeTone);
    let [outside, inside] = [61, 58].map(|note| vec![Note(note); 8]);
    let [sharps, flats] = ["C#4", "Bb3"].map(|name| [name; 8].join(" "));
    for (readings, tune, key, expected) in [
        (&all[..], 0, DEFAULT_KEY, "Am C/A G7 C5 A3 ?"),
        (&all[..], 349, DEFAULT_KEY, "Cm Eb/C Bb7 Eb5 C4 ?"),
        // C# and A# outside and inside D minor, below and at the count that is judged.
        (&[Note(61), Note(58)][..], 0, DEFAULT_KEY, "Db4 Bb3"),
        (&[Note(61), Note(58)][..], 0, whole_tone, "C#4 A#3"),
        (&outside[..], 0, DEFAULT_KEY, &sharps[..]),
        (&inside[..], 0, DEFAULT_KEY, &flats[..]),
    ] {
        let areas: Vec<Area> = (readings.iter().cloned().zip(0..))
            .map(|(reading, at)| Area {
                from: f64::from(at),
                to: f64::from(at) + 1.0,
                reading,
                certainty: 1.0,
            })
            .collect();
        let names = area_names(&areas, tune, Some(key))
            .into_iter()
            .map(|a| a.name);
        assert_eq!(names.collect::<Vec<_>>().join(" "), expected);
    }
}

#[test]
fn a_samplers_file_is_wanted_while_its_window_is_open() {
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let id = crate::BUNDLED_SAMPLER_ID;
    let handle = crate::ui::panel_probe::probe_instrument_handle(id, "Sampler", Vec::new());
    let file = PathBuf::from("no such folder/no such sample.wav");
    *handle.sample_path.lock().unwrap() = Some(file.clone());
    app.tracks[idx].slot = crate::InstrumentSlot::Plugin(handle);
    for (open, expected) in [(true, Analysis::Waiting), (false, Analysis::Unknown)] {
        app.tracks[idx].view.show_editor = open;
        app.poll_sample_analyses();
        assert_eq!(app.sample_files.analyses.of(&file), expected);
    }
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
