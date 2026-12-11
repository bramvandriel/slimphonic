//! The clip cut (`cut_clips`, `ClipInstanceCopy::split_at`) on the session model.

use super::*;
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::automation::lfo::LfoGenerator;
use crate::clip_mix::{resolve_track, ClipFade, ClipStretch, ResolvedClip};
use crate::clip_placement::PlacementLength;
use crate::tempo_map::TempoMap;
use crate::InstrumentKind;

fn pinned(beats: f32) -> PlacementLength {
    PlacementLength::Pinned(beats)
}

fn selected(app: &SlimphonicApp, idx: usize, kind: ClipKind, id: u64) -> SelectedClipInstance {
    SelectedClipInstance::on_track(app.tracks[idx].id, kind, id)
}

/// A MIDI clip placed at 4 and pinned to 4 beats on a fresh track.
fn midi_clip(app: &mut SlimphonicApp) -> (usize, u64) {
    let track = app.add_track(InstrumentKind::TriadicSynth);
    let lib = app.create_kept_midi_clip(Some(track));
    app.create_midi_instance(track, lib, 4.0);
    let id = app.tracks[track].midi_instances[0].id;
    app.tracks[track].midi_instances[0].placement.length = pinned(4.0);
    (track, id)
}

#[test]
fn split_keeps_left_fade_in_right_fade_out() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_track(InstrumentKind::Sample);
    let path = temp_wav("cut_fades", 44100, 176_400);
    app.create_sample_instance(track, &path, 0.0);
    let _ = std::fs::remove_file(&path);
    let fade = |secs| ClipFade {
        manual_secs: Some(secs),
        tension: None,
    };
    let inst = &mut app.tracks[track].sample_instances[0];
    (inst.fade_in, inst.fade_out, inst.gain_db) = (fade(0.25), fade(0.5), 3.0);
    inst.stretch = ClipStretch::Ratio(1.5);
    let id = inst.id;
    let sel = selected(&app, track, ClipKind::Sample, id);
    assert!(app.cut_clips(&[(sel, vec![2.0])], false));
    let list = &app.tracks[track].sample_instances;
    assert_eq!(list.len(), 2);
    let (left, right) = (&list[0], &list[1]);
    assert_eq!(left.id, id);
    assert_ne!(right.id, id);
    assert_eq!(
        (left.fade_in, left.fade_out),
        (fade(0.25), ClipFade::default())
    );
    assert_eq!(
        (right.fade_in, right.fade_out),
        (ClipFade::default(), fade(0.5))
    );
    for half in [left, right] {
        assert_eq!(half.gain_db, 3.0);
        assert_eq!(half.stretch, ClipStretch::Ratio(1.5));
    }
}

fn frames_of(
    instances: &[crate::SampleClipInstance],
    library: &[crate::SampleLibraryClip],
    map: &TempoMap,
) -> Vec<ResolvedClip> {
    resolve_track(instances, library, map, 48_000, false)
}

#[test]
fn split_on_a_ramp_keeps_each_halfs_audio() {
    halves_keep_the_audio(crate::tempo_map::test_ramp_map());
}

#[test]
fn split_on_a_tempo_step_keeps_each_halfs_audio() {
    let segment = |start_beat, end_beat, from_bpm, to_bpm| crate::tempo_map::Segment {
        start_beat,
        end_beat,
        from_bpm,
        to_bpm,
        start_secs: 0.0,
    };
    // 120 BPM, then a drop to 60 within a hundredth of a beat at beat 4.
    let map = TempoMap::new(
        120.0,
        vec![
            segment(0.0, 4.0, 120.0, 120.0),
            segment(4.0, 4.01, 120.0, 60.0),
        ],
    );
    halves_keep_the_audio(map);
}

/// A sample clip over beats 2.. cut at beat 5, past the tempo change, plays the same source
/// frames in its two halves as whole.
fn halves_keep_the_audio(map: TempoMap) {
    let library = [crate::SampleLibraryClip {
        id: 1,
        name: "loop".to_string(),
        path: std::path::PathBuf::new(),
        natural_length_secs: 8.0,
        tempo_bpm: None,
        overview: None,
        color_override: None,
        original_frames: None,
    }];
    let libs = ClipLibraries {
        midi: &[],
        sample: &library,
        automation: &[],
        beats_per_bar: 4.0,
        map: map.clone(),
        waiting: &[],
    };
    for stretch in [ClipStretch::Off, ClipStretch::Ratio(1.5)] {
        let mut whole = crate::SampleClipInstance {
            id: 1,
            sample_id: 1,
            placement: Placement::at(2.0),
            fade_in: Default::default(),
            fade_out: Default::default(),
            gain_db: 0.0,
            stretch,
        };
        whole.placement.trim_start = 1.0;
        whole.placement.length = pinned(5.0);
        // The cut falls on the ramp, past the clip's start tempo.
        let (left, right) = ClipInstanceCopy::Sample(whole.clone())
            .split_at(5.0, &libs)
            .expect("inside the clip");
        let (ClipInstanceCopy::Sample(left), ClipInstanceCopy::Sample(right)) = (left, right)
        else {
            panic!("a sample clip splits into sample clips");
        };
        let o = frames_of(&[whole], &library, &map).remove(0);
        let l = frames_of(&[left], &library, &map).remove(0);
        let r = frames_of(&[right], &library, &map).remove(0);
        // The source frame each timeline frame plays; halves agree with the whole to rounding.
        let source_at =
            |c: &ResolvedClip, frame: i64| frame - c.start_frame + c.source_offset_frames;
        let close = |a: i64, b: i64| (a - b).abs() <= 2;
        assert!(close(l.start_frame, o.start_frame), "{stretch:?}");
        assert!(close(l.source_offset_frames, o.source_offset_frames));
        assert!(
            close(l.start_frame + l.len_frames, r.start_frame),
            "{stretch:?}"
        );
        assert!(close(
            r.start_frame + r.len_frames,
            o.start_frame + o.len_frames
        ));
        let frames = [
            r.start_frame,
            r.start_frame + r.len_frames / 2,
            r.start_frame + r.len_frames - 1,
        ];
        for frame in frames {
            assert!(
                close(source_at(&r, frame), source_at(&o, frame)),
                "{stretch:?} {frame}"
            );
        }
        let early = l.start_frame + 100;
        assert!(close(source_at(&l, early), source_at(&o, early)));
    }
}

#[test]
fn a_cut_lfo_right_half_keeps_trim_zero_and_renders_from_content_0() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_automation_track();
    let clip = app.create_generated_automation_clip(LfoGenerator::default());
    app.create_automation_instance(track, clip, 0.0);
    app.refresh_generated_automation();
    let id = app.tracks[track].automation_instances[0].id;
    let sel = selected(&app, track, ClipKind::Automation, id);
    // A default clip is four bars long; cut it at the bar line of its third bar.
    assert!(app.cut_clips(&[(sel, vec![8.0])], false));
    let list = &app.tracks[track].automation_instances;
    assert_eq!(list.len(), 2);
    let right = list.iter().find(|i| i.id != id).unwrap();
    assert_eq!(right.placement.start_beat, 8.0);
    assert_eq!(right.placement.trim_start, 0.0);
    assert_eq!(right.placement.length, pinned(8.0));
    let left = list.iter().find(|i| i.id == id).unwrap();
    assert_eq!(left.placement.length, pinned(8.0));
    // The right half plays the clip's content from 0, as a fresh clip of that length does.
    let fresh = app.create_generated_automation_clip(LfoGenerator::default());
    let points = |app: &SlimphonicApp, id| {
        let lib = app.automation_library.iter().find(|c| c.id == id).unwrap();
        lib.points_at(8.0, 120.0)
    };
    assert_eq!(points(&app, clip)[..], points(&app, fresh)[..]);
    assert!(!points(&app, clip).is_empty());

    let dir = std::env::temp_dir().join(format!("slimphonic_cut_lfo_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    app.save_project_as(dir.clone()).expect("save");
    let mut reopened = SlimphonicApp::for_test();
    reopened.open_project(dir.clone()).expect("open");
    std::fs::remove_dir_all(&dir).ok();
    let list = &reopened.tracks[track].automation_instances;
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|i| i.placement.trim_start == 0.0));
    assert!(list.iter().any(|i| i.placement.start_beat == 8.0));
}

#[test]
fn cut_below_min_length_is_skipped() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = midi_clip(&mut app);
    let sel = selected(&app, track, ClipKind::Midi, id);
    let depth = app.undo.undo_stack.len();
    // Barely inside: the left part could not be that short.
    assert!(!app.cut_clips(&[(sel, vec![4.001])], false));
    assert_eq!(app.tracks[track].midi_instances.len(), 1);
    assert_eq!(
        app.tracks[track].midi_instances[0].placement.length,
        pinned(4.0)
    );
    assert_eq!(app.undo.undo_stack.len(), depth, "no undo step");
}

#[test]
fn drop_shorter_writes_back_the_survivor_equal_drops_right() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = midi_clip(&mut app);
    let sel = selected(&app, track, ClipKind::Midi, id);
    // Equal halves: the right goes, the original stays in place.
    assert!(app.cut_clips(&[(sel, vec![6.0])], true));
    let list = &app.tracks[track].midi_instances;
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].id, list[0].placement.start_beat), (id, 4.0));
    assert_eq!(list[0].placement.length, pinned(2.0));
    // The left part is the shorter now: it goes and the right part is what is left.
    assert!(app.cut_clips(&[(sel, vec![4.5])], true));
    let list = &app.tracks[track].midi_instances;
    assert_eq!(list.len(), 1);
    assert_ne!(list[0].id, id);
    assert_eq!(
        (list[0].placement.start_beat, list[0].placement.trim_start),
        (4.5, 0.5)
    );
    assert_eq!(list[0].placement.length, pinned(1.5));
}

#[test]
fn a_cut_selects_all_parts_of_a_selected_clip_and_leaves_an_unselected_one_alone() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = midi_clip(&mut app);
    let sel = selected(&app, track, ClipKind::Midi, id);
    assert!(app.cut_clips(&[(sel, vec![5.0, 6.0])], false));
    assert_eq!(app.tracks[track].midi_instances.len(), 3);
    assert!(
        app.clip_selection.is_empty(),
        "an unselected clip stays out"
    );

    app.clip_selection.replace(vec![sel]);
    assert!(app.cut_clips(&[(sel, vec![4.5])], false));
    assert_eq!(app.tracks[track].midi_instances.len(), 4);
    assert_eq!(app.clip_selection.len(), 2, "the clip and its new part");
    assert!(app.clip_selection.contains(&sel));
}

/// The ids of a track's MIDI instances, in list order.
fn midi_ids(app: &SlimphonicApp, track: usize) -> Vec<u64> {
    app.tracks[track]
        .midi_instances
        .iter()
        .map(|i| i.id)
        .collect()
}

#[test]
fn a_cut_keeps_the_stacking_order_of_sample_clips() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_track(InstrumentKind::Sample);
    let path = temp_wav("cut_stack", 44100, 176_400);
    app.create_sample_instance(track, &path, 0.0);
    app.create_sample_instance(track, &path, 2.0);
    let _ = std::fs::remove_file(&path);
    let [under, over] = [0, 1].map(|i| app.tracks[track].sample_instances[i].id);
    let resolved = |app: &SlimphonicApp| {
        let t = &app.tracks[track];
        let r = resolve_track(
            &t.sample_instances,
            &app.sample_library,
            &app.played_map(),
            48_000,
            false,
        );
        // What the clip stack plays in the overlap, by instance id.
        let frame = 3 * 48_000 / 2 * 2;
        let w = crate::clip_mix::weights_at(&r, frame);
        r.iter().zip(w).map(|(c, w)| (c.id, w)).collect::<Vec<_>>()
    };
    // No automatic crossfade: the covering clip simply plays in the overlap.
    let no_fade = ClipFade {
        manual_secs: Some(0.0),
        tension: None,
    };
    app.tracks[track].sample_instances[1].fade_in = no_fade;
    let before = resolved(&app);
    let sel = selected(&app, track, ClipKind::Sample, under);
    assert!(app.cut_clips(&[(sel, vec![4.0])], false));
    let ids: Vec<u64> = app.tracks[track]
        .sample_instances
        .iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(
        (ids[0], ids[2]),
        (under, over),
        "the covering clip stays on top"
    );
    let after = resolved(&app);
    // The covering clip still plays alone in the overlap; the cut clip's halves are covered.
    let weight_of = |v: &[(u64, f32)], id| v.iter().find(|(i, _)| *i == id).unwrap().1;
    assert_eq!(weight_of(&before, over), 1.0);
    assert_eq!(weight_of(&after, over), 1.0);
    assert!(after
        .iter()
        .filter(|(i, _)| *i != over)
        .all(|(_, w)| *w == 0.0));
}

#[test]
fn a_cut_whose_right_part_survives_drops_the_old_selection_entry() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = midi_clip(&mut app);
    let sel = selected(&app, track, ClipKind::Midi, id);
    app.clip_selection.replace(vec![sel]);
    assert!(app.cut_clips(&[(sel, vec![4.5])], true));
    let survivor = app.tracks[track].midi_instances[0].id;
    assert_ne!(survivor, id);
    assert!(
        !app.clip_selection.contains(&sel),
        "the dropped part is not selected"
    );
    assert!(app
        .clip_selection
        .contains(&selected(&app, track, ClipKind::Midi, survivor)));
    assert_eq!(app.clip_selection.len(), 1);
}

#[test]
fn a_cut_within_a_hundredth_of_an_edge_is_refused_and_changes_nothing() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = midi_clip(&mut app);
    let sel = selected(&app, track, ClipKind::Midi, id);
    let depth = app.undo.undo_stack.len();
    for beat in [4.007, 7.993] {
        assert!(!app.cut_clips(&[(sel, vec![beat])], false), "{beat}");
    }
    assert_eq!(midi_ids(&app, track), vec![id]);
    assert_eq!(app.undo.undo_stack.len(), depth);
}

#[test]
fn a_generated_clip_cut_below_its_minimal_length_is_refused() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_automation_track();
    let faded = LfoGenerator {
        fade_in_beats: 8.0,
        fade_out_beats: 8.0,
        ..LfoGenerator::default()
    };
    let clip = app.create_generated_automation_clip(faded);
    app.create_automation_instance(track, clip, 0.0);
    app.refresh_generated_automation();
    let id = app.tracks[track].automation_instances[0].id;
    let sel = selected(&app, track, ClipKind::Automation, id);
    // Both halves would be shorter than the fades need.
    assert!(!app.cut_clips(&[(sel, vec![8.0])], false));
    assert_eq!(app.tracks[track].automation_instances.len(), 1);
}

#[test]
fn several_beats_on_one_sample_clip_give_distinct_ids_in_order() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_track(InstrumentKind::Sample);
    let path = temp_wav("cut_many", 44100, 176_400);
    app.create_sample_instance(track, &path, 0.0);
    let _ = std::fs::remove_file(&path);
    let id = app.tracks[track].sample_instances[0].id;
    let sel = selected(&app, track, ClipKind::Sample, id);
    assert!(app.cut_clips(&[(sel, vec![1.0, 2.0, 3.0])], false));
    let list = &app.tracks[track].sample_instances;
    let starts: Vec<f32> = list.iter().map(|i| i.placement.start_beat).collect();
    assert_eq!(starts, vec![0.0, 1.0, 2.0, 3.0]);
    assert_eq!(list[0].id, id);
    let mut ids: Vec<u64> = list.iter().map(|i| i.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 4);
}

#[test]
fn undo_and_redo_of_a_cut_restore_ids_and_order_and_the_selection_that_still_exists() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = midi_clip(&mut app);
    let sel = selected(&app, track, ClipKind::Midi, id);
    app.clip_selection.replace(vec![sel]);
    assert!(app.cut_clips(&[(sel, vec![5.0, 6.0])], false));
    let cut_ids = midi_ids(&app, track);
    let cut_selection = app.clip_selection.clone();
    assert_eq!(cut_ids.len(), 3);
    app.undo();
    assert_eq!(midi_ids(&app, track), vec![id]);
    // The selection is no part of the undo history: it keeps the parts' ids, and only the ones
    // that exist count.
    assert_eq!(app.clip_selection_resolved().len(), 1);
    assert!(app.clip_selection.contains(&sel));
    app.redo();
    assert_eq!(midi_ids(&app, track), cut_ids);
    assert_eq!(app.clip_selection, cut_selection);
    assert_eq!(app.clip_selection_resolved().len(), 3);
}

#[test]
fn the_song_ends_where_a_cut_generated_clip_ends_for_the_loop_and_the_export() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_automation_track();
    let clip = app.create_generated_automation_clip(LfoGenerator::default());
    app.create_automation_instance(track, clip, 0.0);
    app.refresh_generated_automation();
    let natural = app.song_length_beats();
    assert_eq!(natural, 16.0, "a default clip is four bars");
    let id = app.tracks[track].automation_instances[0].id;
    let sel = selected(&app, track, ClipKind::Automation, id);
    // The shorter right part is dropped: the survivor is pinned shorter than the library clip.
    assert!(app.cut_clips(&[(sel, vec![natural - 5.0])], true));
    assert_eq!(app.song_length_beats(), natural - 5.0);
    assert_eq!(app.export_context().song_beats, natural - 5.0);
    assert_eq!(
        app.loop_length_bars(),
        3.0,
        "an 11-beat song loops at three bars"
    );
}

/// A Samples track with a 4 s take (8 beats at 120 BPM) at beat 2, and its id.
fn take_track(app: &mut SlimphonicApp, name: &str, start: f32) -> (usize, u64) {
    let track = app.add_track(InstrumentKind::Sample);
    let path = temp_wav(name, 44100, 176_400);
    app.create_sample_instance(track, &path, start);
    let _ = std::fs::remove_file(&path);
    (track, app.tracks[track].sample_instances[0].id)
}

fn lane_of(app: &SlimphonicApp, track: usize) -> Vec<(u64, f32, f32, f32)> {
    let libs = app.clip_libraries();
    let list = &app.tracks[track].sample_instances;
    list.iter()
        .map(|i| {
            let (start, trim) = (i.start_beat, i.placement.trim_start);
            (i.id, start, trim, i.length_beats(libs.sample, &libs.map))
        })
        .collect()
}

#[test]
fn a_copied_take_span_lies_on_top_with_the_takes_audio_and_a_lead() {
    let mut app = SlimphonicApp::for_test();
    let (track, take) = take_track(&mut app, "copy_span", 2.0);
    let before = lane_of(&app, track);
    // (lo, hi, the copy's start and end): 10 ms is 0.02 beat at 120 BPM; 3 ms after the take's
    // start is 0.006; before it, the take's start; hi past the end, the end.
    let cases = [
        (5.0, 7.0, 4.98, 7.0),
        (2.006, 7.0, 2.0, 7.0),
        (1.0, 7.0, 2.0, 7.0),
        (5.0, 99.0, 4.98, 10.0),
        (7.0, 5.0, 4.98, 7.0),
    ];
    for (lo, hi, start, end) in cases {
        let id = app.copy_take_span(track, take, lo, hi, track).unwrap();
        let list = &app.tracks[track].sample_instances;
        let copy = list.last().unwrap();
        assert_eq!(copy.id, id);
        let libs = app.clip_libraries();
        let got = (
            copy.start_beat,
            copy.start_beat + copy.length_beats(libs.sample, &libs.map),
        );
        assert!(
            (got.0 - start).abs() < 1e-3 && (got.1 - end).abs() < 1e-3,
            "{lo} {hi}: {got:?}"
        );
        let track_id = app.tracks[track].id;
        let sel = SelectedClipInstance::on_track(track_id, ClipKind::Sample, id);
        assert!(app.clip_selection.len() == 1 && app.clip_selection.contains(&sel));
        app.undo();
        assert_eq!(
            lane_of(&app, track),
            before,
            "one undo step restores the lane"
        );
    }
}

#[test]
fn an_empty_or_unknown_take_span_copies_nothing() {
    let mut app = SlimphonicApp::for_test();
    let (track, take) = take_track(&mut app, "copy_empty", 2.0);
    for (id, lo, hi) in [
        (take, 5.0, 5.0),
        (take, 11.0, 12.0),
        (take, 0.0, 1.0),
        (0, 3.0, 4.0),
    ] {
        assert_eq!(
            app.copy_take_span(track, id, lo, hi, track),
            None,
            "{lo} {hi}"
        );
    }
    assert_eq!(app.tracks[track].sample_instances.len(), 1);
}

#[test]
fn a_copied_take_span_and_its_take_are_one_take_row() {
    let mut app = SlimphonicApp::for_test();
    let (track, take) = take_track(&mut app, "copy_row_a", 2.0);
    let other = temp_wav("copy_row_b", 44100, 176_400);
    app.create_sample_instance(track, &other, 2.0);
    let _ = std::fs::remove_file(&other);
    app.copy_take_span(track, take, 4.0, 6.0, track).unwrap();
    let list = &app.tracks[track].sample_instances;
    let resolved = resolve_track(list, &app.sample_library, &app.played_map(), 48_000, false);
    let samples: Vec<u64> = list.iter().map(|i| i.sample_id).collect();
    let rows = crate::clip_mix::take_rows(&resolved, &samples).rows;
    // The take and its copy share one row; the other file has its own.
    let indices: Vec<Vec<usize>> = rows
        .iter()
        .map(|r| r.iter().map(|&(i, _)| i).collect())
        .collect();
    assert_eq!(indices, vec![vec![0, 2], vec![1]]);
}

#[test]
fn a_take_span_is_not_copied_on_a_frozen_track() {
    let mut app = SlimphonicApp::for_test();
    let (track, take) = take_track(&mut app, "copy_frozen", 2.0);
    app.tracks[track].frozen = Some(crate::Frozen::stub());
    assert_eq!(app.copy_take_span(track, take, 4.0, 6.0, track), None);
    assert_eq!(app.tracks[track].sample_instances.len(), 1);
    assert!(app.status.text().is_some());
}

#[test]
fn a_take_span_copied_to_another_track_lands_there_at_the_same_position() {
    let mut app = SlimphonicApp::for_test();
    let (track, take) = take_track(&mut app, "copy_other", 2.0);
    let (lane, _) = take_track(&mut app, "copy_other_lane", 0.0);
    let id = app.copy_take_span(track, take, 5.0, 7.0, lane).unwrap();
    assert_eq!(app.tracks[track].sample_instances.len(), 1);
    let copy = app.tracks[lane].sample_instances.last().unwrap();
    assert_eq!(copy.id, id);
    assert!((copy.start_beat - 4.98).abs() < 1e-3);
    let sel = SelectedClipInstance::on_track(app.tracks[lane].id, ClipKind::Sample, id);
    assert!(app.clip_selection.contains(&sel));
    // A frozen target refuses, whatever the source.
    app.tracks[lane].frozen = Some(crate::Frozen::stub());
    assert_eq!(app.copy_take_span(track, take, 5.0, 7.0, lane), None);
}
