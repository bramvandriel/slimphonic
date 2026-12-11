//! The one placing function: which lanes take which clip, and how many undo steps a Browser
//! drop of each clip kind takes.

use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::lane_owner::LaneOwner;
use crate::midi_clip::MidiAutomationTarget;
use crate::{ClipRef, DragPayload, InstrumentKind, SlimphonicApp};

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
            let (last3, rest) = (&lane[lane.len() - 3..], &lane[..lane.len() - 3]);
            let moved: Vec<u64> = if action == "move" {
                set.to_vec()
            } else {
                // The copies sit after the untouched originals, in the originals' order.
                assert_eq!(rest, [a, b, c, d]);
                let new: Vec<u64> = app.tracks[track].sample_instances[4..]
                    .iter()
                    .map(|i| i.id)
                    .collect();
                new
            };
            assert_eq!(last3, moved, "{action} of {picks:?}");
            if action == "move" {
                assert_eq!(rest, [d]);
            } else {
                let starts: Vec<f32> = app.tracks[track].sample_instances[4..]
                    .iter()
                    .map(|i| i.start_beat)
                    .collect();
                assert!(
                    starts[0] < starts[1] && starts[1] < starts[2],
                    "{action}: {starts:?}"
                );
            }
        }
    }
    std::fs::remove_file(&wav).ok();
}
