//! The one placing function: which lanes take which clip, and how many undo steps a Browser
//! drop of each clip kind takes.

use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::lane_owner::LaneOwner;
use crate::midi_clip::MidiAutomationTarget;
use crate::{ClipKind, ClipRef, DragPayload, InstrumentKind, SlimphonicApp};

#[test]
fn a_clone_takes_the_first_bar_line_where_it_is_free_for_its_whole_length() {
    // (the lane's spans, the cloned clip's end, the bar, the length at a start, the start).
    type Case = (&'static [(f32, f32)], f32, f32, fn(f32) -> f32, f32);
    let cases: [Case; 5] = [
        // At the end of the lane, on and off a bar line.
        (&[(0.0, 4.0)], 4.0, 4.0, |_| 4.0, 4.0),
        (&[(0.0, 5.0)], 5.0, 4.0, |_| 4.0, 8.0),
        // A gap too small for it is passed over.
        (&[(0.0, 4.0), (10.0, 14.0)], 4.0, 4.0, |_| 8.0, 16.0),
        // 7/8: bars of 3.5 beats.
        (&[(0.0, 4.0)], 4.0, 3.5, |_| 3.5, 7.0),
        // A sample is shorter in beats where the song is slower.
        (
            &[(0.0, 4.0), (9.0, 12.0)],
            4.0,
            4.0,
            |at| if at < 8.0 { 6.0 } else { 2.0 },
            12.0,
        ),
    ];
    for (spans, from, bar, length, want) in cases {
        assert_eq!(super::free_bar(spans, from, bar, length), want, "{spans:?}");
    }
}

#[test]
fn a_clones_number_keeps_its_digits() {
    for (name, next) in [("Snare 01", "Snare 02"), ("Bass-09", "Bass-10")] {
        assert_eq!(crate::app_midi::clone_name(name, |_| false), next);
    }
}

#[test]
fn cloning_a_placed_clip_of_each_kind_is_one_undo_step() {
    let mut app = SlimphonicApp::for_test();
    let instrument = app.add_empty_instrument_track();
    let midi = app.create_kept_midi_clip(Some(instrument));
    app.create_midi_instance(instrument, midi, 0.0);
    let sample = app.add_track(InstrumentKind::Sample);
    let wav = temp_wav("clone_placed", 44100, 44100);
    app.create_sample_instance(sample, &wav, 1.0);
    std::fs::remove_file(&wav).ok();
    let automation = app.add_automation_track();
    let knob = app.create_automation_clip(4.0);
    app.create_automation_instance(automation, knob, 0.0);
    // An outside tempo twice the project's moves no clip: the clone lands by the project's.
    app.tempo_row.from_outside = true;
    app.tempo_row.external_bpm = Some(240.0);

    let rows = [
        (instrument, ClipKind::Midi),
        (sample, ClipKind::Sample),
        (automation, ClipKind::Automation),
    ];
    for (row, kind) in rows {
        let libraries = |app: &SlimphonicApp| {
            (
                app.midi_library.len(),
                app.sample_library.len(),
                app.automation_library.len(),
            )
        };
        let before = libraries(&app);
        let owner = LaneOwner::Track(row);
        let id = app.tracks[row].clip_ids(kind)[0];
        app.clone_placed_clip(&owner, kind, id);
        let ids = app.tracks[row].clip_ids(kind);
        assert_eq!(ids.len(), 2, "{kind:?}");
        let [old, new] = [ids[0], ids[1]].map(|id| {
            let copy = app.instance_copy(&owner, kind, id).unwrap();
            let name = app.clip_libraries().name(copy.clip_ref()).unwrap();
            (copy.start_beat(), name)
        });
        assert_eq!(new.0, 4.0, "{kind:?}: the next bar line");
        assert_ne!(new.1, old.1, "{kind:?}");
        let selected: Vec<u64> = (app.clip_selection.iter().map(|s| s.instance_id)).collect();
        assert_eq!(selected, ids[1..], "{kind:?}: the clone is selected");
        app.undo();
        assert_eq!(app.tracks[row].clip_ids(kind).len(), 1, "{kind:?}");
        assert_eq!(libraries(&app), before, "{kind:?}");
    }

    // A frozen track's menu greys it with the reason.
    app.tracks[sample].frozen = Some(crate::Frozen::stub());
    let owner = LaneOwner::Track(sample);
    let clip = app.tracks[sample].clip_ids(ClipKind::Sample)[0];
    let clip = app.instance_copy(&owner, ClipKind::Sample, clip).unwrap();
    let reason = app.clone_refusal(&owner, clip.clip_ref()).expect("greyed");
    assert!(reason.starts_with("Unfreeze"), "{reason}");
}

#[test]
fn a_clip_fits_the_lanes_the_old_call_sites_offered_it() {
    let mut app = SlimphonicApp::for_test();
    let instrument = app.add_empty_instrument_track();
    let sample = app.add_track(InstrumentKind::Sample);
    let automation = app.add_automation_track();
    let midi = app.create_kept_midi_clip(Some(instrument));
    let wav = temp_wav("clip_fits_table", 44100, 44100);
    let sample_clip = app.find_or_create_sample_clip(&wav).unwrap();
    std::fs::remove_file(&wav).ok();
    let knob = app.create_automation_clip(4.0);

    // A MIDI clip was never refused by the placing code; a sample clip only off the sample and
    // recording tracks; a knob clip only on the tempo row.
    let cases = [
        (ClipRef::Midi(midi), LaneOwner::Track(instrument), true),
        (ClipRef::Midi(midi), LaneOwner::Track(sample), true),
        (ClipRef::Sample(sample_clip), LaneOwner::Track(sample), true),
        (
            ClipRef::Sample(sample_clip),
            LaneOwner::Track(instrument),
            false,
        ),
        (
            ClipRef::Sample(sample_clip),
            LaneOwner::Track(automation),
            false,
        ),
        (ClipRef::Sample(sample_clip), LaneOwner::TempoRow, false),
        (
            ClipRef::Automation(knob),
            LaneOwner::Track(automation),
            true,
        ),
        (ClipRef::Automation(knob), LaneOwner::TempoRow, false),
    ];
    for (clip, owner, fits) in cases {
        assert_eq!(app.clip_fits(clip, &owner), fits, "{clip:?} on {owner:?}");
    }
    let lane = LaneOwner::MidiLane {
        midi_clip_id: midi,
        target: MidiAutomationTarget::ModWheel,
    };
    assert!(app.clip_fits(ClipRef::Automation(knob), &lane));
}

#[test]
fn a_refused_placement_adds_no_instance() {
    let mut app = SlimphonicApp::for_test();
    let instrument = app.add_empty_instrument_track();
    let wav = temp_wav("place_refused", 44100, 44100);
    let sample_clip = app.find_or_create_sample_clip(&wav).unwrap();
    std::fs::remove_file(&wav).ok();
    assert_eq!(
        app.place_clip(
            &LaneOwner::Track(instrument),
            ClipRef::Sample(sample_clip),
            0.0
        ),
        None
    );
    assert!(app.tracks[instrument].sample_instances.is_empty());
}

#[test]
fn a_browser_drop_of_each_clip_kind_is_one_undo_step() {
    let mut app = SlimphonicApp::for_test();
    let instrument = app.add_empty_instrument_track();
    let midi = app.create_kept_midi_clip(Some(instrument));
    let sample = app.add_track(InstrumentKind::Sample);
    let wav = temp_wav("drop_one_step", 44100, 44100);
    let lane = app.add_automation_track();
    let knob = app.create_automation_clip(4.0);
    let drops = [
        (instrument, DragPayload::MidiFromLibrary(midi)),
        (sample, DragPayload::Wav(wav.clone())),
        (lane, DragPayload::AutomationFromLibrary(knob)),
    ];
    for (idx, payload) in drops {
        let steps = app.undo.undo_stack.len();
        app.drop_on_track(idx, payload, 0.0, true);
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "track {idx}");
    }
    std::fs::remove_file(&wav).ok();
    assert_eq!(app.tracks[instrument].midi_instances.len(), 1);
    assert_eq!(app.tracks[sample].sample_instances.len(), 1);
    assert_eq!(app.tracks[lane].automation_instances.len(), 1);
}

#[test]
fn a_moved_pasted_or_duplicated_set_of_sample_clips_keeps_its_stacking_order() {
    use crate::app_clips::SelectedClipInstance;
    use crate::ClipKind;
    let wav = temp_wav("set_stacking", 44100, 44100);
    for picks in [[2, 0, 1], [1, 2, 0]] {
        for action in ["move", "paste", "duplicate", "duplicate for drag"] {
            let mut app = SlimphonicApp::for_test();
            let track = app.add_track(InstrumentKind::Sample);
            // A under B under C, then an unrelated D on top.
            for start in [0.0, 1.0, 2.0, 10.0] {
                app.create_sample_instance(track, &wav, start);
            }
            let ids = |app: &SlimphonicApp| -> Vec<u64> {
                app.tracks[track]
                    .sample_instances
                    .iter()
                    .map(|i| i.id)
                    .collect()
            };
            let [a, b, c, d] = ids(&app)[..] else {
                panic!()
            };
            let sel =
                |id| SelectedClipInstance::on_track(app.tracks[track].id, ClipKind::Sample, id);
            let set = [a, b, c];
            let selection: Vec<_> = picks.map(|p| sel(set[p])).into();
            app.clip_selection.replace(selection.clone());
            match action {
                "move" => {
                    let plan = app
                        .dragged_clip_set(ClipKind::Sample, &LaneOwner::Track(track), c, 0.0)
                        .unwrap();
                    app.move_clip_set(&plan, 20.0);
                }
                "paste" => {
                    app.copy_selected_clips();
                    app.paste_clips_at_playhead();
                }
                "duplicate" => {
                    app.duplicate_selected_clip();
                }
                _ => {
                    app.duplicate_selection_for_drag(selection[0]);
                }
            }
            let lane = ids(&app);
            if action == "move" {
                assert_eq!(lane, [d, a, b, c], "move of {picks:?}");
            } else {
                // The copies sit after the untouched originals, stacked as those are.
                assert_eq!(lane[..4], [a, b, c, d], "{action} of {picks:?}");
                assert_eq!(lane.len(), 7, "{action} of {picks:?}");
                let starts: Vec<f32> = app.tracks[track].sample_instances[4..]
                    .iter()
                    .map(|i| i.start_beat)
                    .collect();
                assert!(starts.is_sorted(), "{action} of {picks:?}: {starts:?}");
            }
        }
    }
    std::fs::remove_file(&wav).ok();
}
