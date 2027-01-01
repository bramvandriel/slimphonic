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
        let mut whole = crate::SampleClipInstance::new(1, 1, Placement::at(2.0));
        whole.stretch = stretch;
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
fn a_copy_and_a_cuts_halves_keep_the_flags_and_a_stamp_plays() {
    let wav = crate::app_samples::sample_clip_instance_tests::temp_wav("flag_copies", 44100, 44100);
    // Paste, duplicate and drag copies share `place_copy`: one of them stands for the three.
    for cut in [false, true] {
        let mut app = SlimphonicApp::for_test();
        let track = app.add_track(InstrumentKind::Sample);
        app.create_sample_instance(track, &wav, 0.0);
        app.tracks[track].sample_instances[0].plays = false;
        app.tracks[track].sample_instances[0].reversed = true;
        let id = app.tracks[track].sample_instances[0].id;
        let sel = selected(&app, track, ClipKind::Sample, id);
        app.clip_selection.replace(vec![sel]);
        if cut {
            assert!(app.cut_clips(&[(sel, vec![0.5])], false));
        } else {
            app.duplicate_selected_clip();
        }
        let lane = &mut app.tracks[track].sample_instances;
        assert!(
            lane.len() == 2 && lane.iter().all(|c| !c.plays && c.reversed),
            "cut {cut}"
        );
        lane.clear();
        // A clip stamped from the library plays.
        app.create_sample_instance(track, &wav, 9.0);
        assert!(app.tracks[track].sample_instances[0].plays);
    }
    std::fs::remove_file(&wav).ok();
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

#[test]
fn a_clip_trimmed_along_keeps_its_drag_rules_over_a_tempo_change_and_when_generated() {
    use crate::clip_placement::InstanceDragKind::{ResizeLeft, ResizeRight};
    let mut app = SlimphonicApp::for_test();
    // Twice the project's tempo from beat 1: the sample clip crosses it.
    app.tempo_row.shown = true;
    let tempo = app.push_library_automation_clip(Vec::new(), 4.0);
    let clip = app.automation_library.iter_mut().find(|c| c.id == tempo);
    let clip = clip.unwrap();
    clip.domain = crate::automation::ClipDomain::Tempo;
    clip.mode = crate::automation::ClipMode::Absolute;
    for point in &mut clip.points {
        point.value = crate::automation::tempo::percent_of_bpm(240.0);
    }
    assert!(app.place_automation_instance(&LaneOwner::TempoRow, tempo, 1.0));
    let (midi, _) = midi_clip(&mut app);
    app.tracks[midi].midi_instances[0].placement.start_beat = 0.0;
    app.tracks[midi].midi_instances[0].placement.length = pinned(16.0);
    let samples = app.add_track(InstrumentKind::Sample);
    let path = temp_wav("trim_followers", 44100, 176_400);
    app.create_sample_instance(samples, &path, 0.0);
    let _ = std::fs::remove_file(&path);
    let lfo = app.add_automation_track();
    let faded = LfoGenerator {
        fade_in_beats: 4.0,
        fade_out_beats: 4.0,
        ..LfoGenerator::default()
    };
    let clip = app.create_generated_automation_clip(faded);
    app.create_automation_instance(lfo, clip, 0.0);

    let end_of = |app: &SlimphonicApp, track: usize, kind: ClipKind| {
        let id = app.tracks[track].clip_ids(kind)[0];
        let (start, len) = app
            .clip_libraries()
            .span(&app.tracks[track], kind, id)
            .unwrap();
        (start, start + len)
    };
    let trim = |app: &mut SlimphonicApp, follower: usize, kind, edge, delta_beats| {
        let pressed = &app.tracks[midi].midi_instances[0];
        let state = InstanceDragState::of_placement(pressed.id, &pressed.placement, edge, 16.0);
        app.clip_selection.replace(vec![
            selected(app, midi, ClipKind::Midi, state.instance_id),
            selected(app, follower, kind, app.tracks[follower].clip_ids(kind)[0]),
        ]);
        let grid = app.snap_grid();
        let snap = false;
        for pointer in [
            None,
            Some(TrimPointer {
                delta_beats,
                grid,
                snap,
            }),
        ] {
            app.trim_clips(ClipTrim {
                owner: LaneOwner::Track(midi),
                kind: ClipKind::Midi,
                state,
                pointer,
            });
        }
    };

    let (_, before) = end_of(&app, samples, ClipKind::Sample);
    trim(&mut app, samples, ClipKind::Sample, ResizeRight, -1.0);
    let (_, after) = end_of(&app, samples, ClipKind::Sample);
    assert!((after - (before - 1.0)).abs() < 1e-3, "{before} -> {after}");

    trim(&mut app, lfo, ClipKind::Automation, ResizeLeft, 12.0);
    assert_eq!(end_of(&app, lfo, ClipKind::Automation), (8.0, 16.0));
    assert_eq!(
        app.tracks[lfo].automation_instances[0].placement.trim_start,
        0.0
    );
}
