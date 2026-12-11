//! Ctrl+J on sample clips: the file holds what the clip player mixes, the lane keeps the
//! stacking order, a clip hiding inside the span refuses, a stretched clip joins at its full
//! render.

use super::SelectedClipInstance;
use crate::app_ab_tests::app_with_engine;
use crate::audio::test_signal;
use crate::audio_backend::fake::FakeDriver;
use crate::{ClipKind, InstrumentKind, SlimphonicApp};
use std::path::PathBuf;
use test_tmp::TestDir;

const RATE: u32 = 48_000;
const REFUSAL: &str = "Join: select every clip inside the span";

struct Rig {
    app: SlimphonicApp,
    _driver: FakeDriver,
    dir: TestDir,
    track: usize,
}

impl Rig {
    /// A saved song with a Samples track: one clip of the two-second `Guitar.wav` (4 beats at
    /// 120) at each of `starts`, in that stacking order, none selected.
    fn new(starts: &[f32]) -> Rig {
        let (mut app, _driver) = app_with_engine();
        let dir = TestDir::new("join_samples");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.path().to_path_buf());
        let track = app.add_track(InstrumentKind::Sample);
        let wav = dir.join("Guitar.wav");
        wav_writer::write_wav_f32(&wav, 2, RATE, &test_signal::stereo(2 * RATE as usize)).unwrap();
        for &start in starts {
            app.create_sample_instance(track, &wav, start);
        }
        app.settle_clip_audio();
        Rig {
            app,
            _driver,
            dir,
            track,
        }
    }

    fn ids(&self) -> Vec<u64> {
        let lane = &self.app.tracks[self.track].sample_instances;
        lane.iter().map(|i| i.id).collect()
    }

    /// Selects the clips at these lane positions.
    fn select(&mut self, picks: &[usize]) {
        let (ids, track_id) = (self.ids(), self.app.tracks[self.track].id);
        let selected = picks
            .iter()
            .map(|&p| SelectedClipInstance::on_track(track_id, ClipKind::Sample, ids[p]))
            .collect();
        self.app.clip_selection.replace(selected);
    }

    /// What the clip player mixes for the clips `ids`, over their span.
    fn reference(&self, ids: &[u64]) -> Vec<f32> {
        let lane = &self.app.tracks[self.track].sample_instances;
        let chosen: Vec<_> = lane
            .iter()
            .filter(|i| ids.contains(&i.id))
            .cloned()
            .collect();
        let map = self.app.played_map();
        let generation = self.app.audio.as_ref().unwrap().map_generation();
        let set = self
            .app
            .clip_audio
            .schedule_for(
                &chosen,
                &self.app.sample_library,
                &map,
                (RATE, generation, self.app.declick_clip_edges),
            )
            .expect("every clip has its full render");
        let from = set.clips.iter().map(|c| c.clip.start_frame).min().unwrap();
        let to = set
            .clips
            .iter()
            .map(|c| c.clip.start_frame + c.clip.len_frames)
            .max()
            .unwrap();
        crate::audio::render_clips(&set, &map, RATE, from, (to - from) as usize)
    }

    /// The file the join made: the newest library entry's.
    fn joined_file(&self) -> PathBuf {
        self.app.sample_library.last().unwrap().path.clone()
    }
}

fn samples_of(path: &std::path::Path) -> Vec<f32> {
    crate::audio::load_audio_file_resampled(path, RATE)
        .unwrap()
        .samples
        .clone()
}

#[test]
fn the_file_holds_what_the_clip_player_mixes_over_the_span_and_lies_in_the_samples_folder() {
    let mut rig = Rig::new(&[0.0, 2.0]);
    let lane = &mut rig.app.tracks[rig.track].sample_instances;
    lane[0].gain_db = -6.0;
    lane[1].gain_db = 3.0;
    let expected = rig.reference(&rig.ids());
    rig.select(&[0, 1]);
    assert!(rig.app.join_selected_clips());
    let file = rig.joined_file();
    assert_eq!(file.parent().unwrap(), rig.dir.join("samples"));
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("Guitar joined"), "{name}");
    let written = samples_of(&file);
    assert!(written.iter().any(|&v| v.abs() > 0.1), "not silent");
    assert_eq!(written[..], expected[..]);
}

#[test]
fn the_lane_gets_one_plain_clip_at_the_topmost_ones_place_and_one_undo_restores_it() {
    // The lane's order: A, X (far away), B; A and B are joined.
    let mut rig = Rig::new(&[0.0, 20.0, 2.0]);
    let before = rig.ids();
    let depth = rig.app.undo.undo_stack.len();
    rig.select(&[0, 2]);
    assert!(rig.app.join_selected_clips());

    let lane = &rig.app.tracks[rig.track].sample_instances;
    assert_eq!(lane.len(), 2);
    assert_eq!(lane[0].id, before[1], "X keeps its place below");
    let joined = &lane[1];
    assert_eq!(joined.placement.start_beat, 0.0);
    assert_eq!(joined.placement.trim_start, 0.0);
    assert_eq!(joined.gain_db, 0.0);
    assert!(matches!(joined.stretch, crate::clip_mix::ClipStretch::Off));
    assert_eq!(rig.app.sample_library.len(), 2, "the old entry stays");
    let selected: Vec<_> = rig
        .app
        .clip_selection
        .iter()
        .map(|s| s.instance_id)
        .collect();
    assert_eq!(selected, [joined.id]);
    assert_eq!(rig.app.undo.undo_stack.len(), depth + 1);

    rig.app.undo();
    assert_eq!(rig.ids(), before);
}

#[test]
fn a_clip_inside_the_span_refuses_and_changes_nothing_one_outside_does_not() {
    // A (bottom) and B (top) selected, U between them in time.
    let mut rig = Rig::new(&[0.0, 1.0, 3.0]);
    let before = rig.ids();
    let depth = rig.app.undo.undo_stack.len();
    rig.select(&[0, 2]);
    assert!(!rig.app.join_selected_clips());
    assert_eq!(rig.app.status.text(), Some(REFUSAL));
    assert_eq!(
        (
            rig.ids(),
            rig.app.undo.undo_stack.len(),
            rig.app.sample_library.len()
        ),
        (before, depth, 1)
    );

    rig.app.tracks[rig.track].sample_instances[1]
        .placement
        .start_beat = 20.0;
    assert!(rig.app.join_selected_clips());
    assert_eq!(rig.app.tracks[rig.track].sample_instances.len(), 2);
}

#[test]
fn a_stretched_clip_joins_at_its_full_render_and_the_file_holds_the_stretched_audio() {
    let mut rig = Rig::new(&[0.0, 10.0]);
    let first = rig.ids()[0];
    rig.app.tracks[rig.track].sample_instances[0].stretch =
        crate::clip_mix::ClipStretch::Ratio(2.0);
    let (map, generation) = (
        rig.app.played_map(),
        rig.app.audio.as_ref().unwrap().map_generation(),
    );
    let lane = rig.app.tracks[rig.track].sample_instances.clone();
    let quick = rig.app.clip_audio.schedule_for(
        &lane,
        &rig.app.sample_library,
        &map,
        (RATE, generation, true),
    );
    assert!(quick.is_none(), "only the quick render is there");

    assert_eq!(rig.app.finish_pending_clip_renders(), None);
    let expected = rig.reference(&rig.ids());
    assert!(
        expected.len() > 2 * 2 * RATE as usize * 2,
        "the stretch is in the span"
    );
    rig.select(&[0, 1]);
    assert!(rig.app.join_selected_clips());
    assert_eq!(samples_of(&rig.joined_file())[..], expected[..]);
    assert!(!rig.ids().contains(&first));
}

#[test]
fn a_tempo_change_inside_the_span_sets_the_files_length_through_the_tempo_map() {
    let mut rig = Rig::new(&[0.0, 8.0]);
    let app = &mut rig.app;
    app.tempo_row.shown = true;
    let tempo = app.push_library_automation_clip(Vec::new(), 4.0);
    let clip = app.automation_library.iter_mut().find(|c| c.id == tempo);
    let clip = clip.unwrap();
    clip.domain = crate::automation::ClipDomain::Tempo;
    clip.mode = crate::automation::ClipMode::Absolute;
    for point in &mut clip.points {
        point.value = crate::automation::tempo::percent_of_bpm(200.0);
    }
    let row = crate::lane_owner::LaneOwner::TempoRow;
    assert!(app.place_automation_instance(&row, tempo, 1.0));
    app.settle_clip_audio();
    let map = app.played_map();
    assert!(map.bpm_at(3.0) > 150.0, "the tempo changed inside the span");
    let clock = crate::tempo_map::SongClock::new(&map, f64::from(RATE));
    // The second clip is two seconds of audio, whatever the tempo.
    let frames = clock.frame_at_beat(8.0) - clock.frame_at_beat(0.0) + 2 * i64::from(RATE);
    rig.select(&[0, 1]);
    assert!(rig.app.join_selected_clips());
    assert_eq!(samples_of(&rig.joined_file()).len() as i64, frames * 2);
}

#[test]
fn a_read_only_song_refuses_with_the_bakes_text_and_no_engine_does_nothing() {
    let mut rig = Rig::new(&[0.0, 2.0]);
    let before = rig.ids();
    rig.select(&[0, 1]);
    rig.app.save.read_only = Some(crate::project::presence::Seen::Open("elsewhere".into()));
    let refusal = rig.app.bake_dir().unwrap_err();
    assert!(!rig.app.join_selected_clips());
    assert_eq!(rig.app.status.text(), Some(refusal.as_str()));
    assert_eq!(rig.ids(), before);

    let mut app = SlimphonicApp::for_test();
    let track = app.add_track(InstrumentKind::Sample);
    let wav = rig.dir.join("Guitar.wav");
    app.create_sample_instance(track, &wav, 0.0);
    app.create_sample_instance(track, &wav, 2.0);
    let selected = app.tracks[track]
        .sample_instances
        .iter()
        .map(|i| SelectedClipInstance::on_track(app.tracks[track].id, ClipKind::Sample, i.id))
        .collect();
    app.clip_selection.replace(selected);
    assert!(!app.join_selected_clips());
    assert_eq!(app.tracks[track].sample_instances.len(), 2);
}

#[test]
fn an_unsaved_song_joins_into_its_working_folder() {
    let mut rig = Rig::new(&[0.0, 2.0]);
    rig.app.save.home = SlimphonicApp::for_test().save.home;
    rig.select(&[0, 1]);
    assert!(rig.app.join_selected_clips());
    let file = rig.joined_file();
    assert!(file.starts_with(rig.app.bake_dir().unwrap()), "{file:?}");
    std::fs::remove_file(file).ok();
}
