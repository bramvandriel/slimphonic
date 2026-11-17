//! The note sink (`note_sink`): a Group whose MIDI effects chain runs takes its own notes
//! (placed clips, takes, live keys, clip play, the audition), and the engine plays the chain's
//! output on its instruments; with the chain empty or off every path is the MIDI destination's.

use super::group_midi_tests::grouped_pair;
use super::*;
use crate::effects::{EffectSlot, NoopEffect};

/// A MIDI effect that runs (a no-op plugin), for a Group's chain.
pub(crate) fn midi_slot() -> Arc<EffectSlot> {
    EffectSlot::new(
        "MIDI FX".to_string(),
        crate::plugin_source::PluginSource::Clap {
            path: "/nowhere/fake.clap".into(),
            plugin_id: "com.slimphonic.fake".to_string(),
        },
        Vec::new(),
        Box::new(NoopEffect),
        None,
    )
}

fn published(app: &SlimphonicApp, idx: usize) -> Vec<(u8, f32)> {
    app.tracks[idx]
        .track
        .midi_notes
        .with_published(|s| s.notes().iter().map(|n| (n.note, n.start_beat)).collect())
}

/// The Group of two with clip 7 on its lane.
fn group_with_clip() -> (SlimphonicApp, usize, usize, usize) {
    let (mut app, group, a, b, clip) = grouped_pair();
    app.create_midi_instance(group, clip, 0.0);
    (app, group, a, b)
}

fn ptrs(handles: &[Arc<crate::audio::TrackHandle>]) -> Vec<*const crate::audio::TrackHandle> {
    handles.iter().map(Arc::as_ptr).collect()
}

#[test]
fn a_group_with_an_empty_or_a_switched_off_midi_chain_publishes_exactly_as_without_one() {
    let snapshot = |app: &SlimphonicApp, idx: [usize; 3]| {
        app.publish_midi_notes(4.0);
        let id = app.tracks[idx[0]].id;
        // The sink's handles as track indices, comparable across apps.
        let sink: Vec<usize> = app
            .note_sink_handles(id)
            .iter()
            .filter_map(|h| app.tracks.iter().position(|t| Arc::ptr_eq(&t.track, h)))
            .collect();
        (idx.map(|i| published(app, i)), sink)
    };
    let (app, group, a, b) = group_with_clip();
    let today = snapshot(&app, [group, a, b]);
    assert_eq!(today.0[1], vec![(60, 1.0)], "the members play the clip");
    assert!(today.0[0].is_empty());
    assert_eq!(today.1, vec![a, b], "the sink is the members");

    let (app, group, a, b) = group_with_clip();
    app.tracks[group].track.midi_effects.edit(|_| ());
    assert_eq!(snapshot(&app, [group, a, b]), today, "an empty chain");

    let (app, group, a, b) = group_with_clip();
    let chain = &app.tracks[group].track.midi_effects;
    chain.edit(|s| s.push(midi_slot()));
    chain.set_enabled(false);
    assert_eq!(snapshot(&app, [group, a, b]), today, "a chain switched off");
}

#[test]
fn a_group_whose_midi_chain_runs_takes_its_clips_notes_and_its_members_none() {
    let (app, group, a, b) = group_with_clip();
    app.tracks[group]
        .track
        .midi_effects
        .edit(|s| s.push(midi_slot()));
    app.publish_midi_notes(4.0);
    assert_eq!(published(&app, group), vec![(60, 1.0)]);
    assert!(published(&app, a).is_empty());
    assert!(published(&app, b).is_empty());
    let group_id = app.tracks[group].id;
    assert_eq!(
        crate::track_hierarchy::midi_destination(&app.tracks, group_id),
        vec![app.tracks[a].id, app.tracks[b].id],
        "the destination still names the instruments"
    );
}

#[test]
fn switching_the_groups_chain_on_or_off_republishes_the_notes_on_the_other_path() {
    let (app, group, a, _b) = group_with_clip();
    let chain = &app.tracks[group].track.midi_effects;
    chain.edit(|s| s.push(midi_slot()));
    app.publish_midi_notes(4.0);
    assert_eq!(published(&app, group), vec![(60, 1.0)]);
    chain.set_enabled(false);
    app.publish_midi_notes(4.0);
    assert!(published(&app, group).is_empty());
    assert_eq!(published(&app, a), vec![(60, 1.0)]);
    chain.set_enabled(true);
    app.publish_midi_notes(4.0);
    assert_eq!(published(&app, group), vec![(60, 1.0)]);
    assert!(published(&app, a).is_empty());
}

#[test]
fn live_keys_clip_play_and_the_audition_of_a_group_whose_chain_runs_go_to_the_group_recorded_on_its_lane(
) {
    let (mut app, group, _a, _b) = group_with_clip();
    app.tracks[group]
        .track
        .midi_effects
        .edit(|s| s.push(midi_slot()));
    let group_id = app.tracks[group].id;
    let handle = app.tracks[group].track.clone();
    app.selection = crate::Selection::single(group_id);
    let routes = app.live_routes();
    assert!(
        routes.pool
            == vec![crate::midi::routing::Destination::recordable(
                handle.clone(),
                Some(group_id)
            )],
        "the one recordable destination, on the Group's lane"
    );
    assert_eq!(
        ptrs(&app.note_sink_handles(group_id)),
        ptrs(std::slice::from_ref(&handle))
    );
    app.start_clip_preview(7);
    assert_eq!(
        ptrs(&app.clip_preview.as_ref().unwrap().handles),
        ptrs(&[handle]),
        "the audition"
    );
}

#[test]
fn only_a_groups_first_sixteen_instruments_are_linked_to_play_its_chain() {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let ids: Vec<u64> = (0..18)
        .map(|_| {
            let i = app.add_empty_instrument_track();
            app.tracks[i].id
        })
        .collect();
    let group = app.group_tracks(&ids).expect("grouped");
    app.stage_routes();
    let linked: Vec<Option<u64>> = ids
        .iter()
        .map(|id| {
            let track = app.tracks.iter().find(|t| t.id == *id).unwrap();
            track.track.staged_note_group()
        })
        .collect();
    assert_eq!(linked[..16], vec![Some(group); 16]);
    assert_eq!(linked[16..], [None, None]);
}

#[test]
fn a_groovebox_play_taking_one_of_two_members_withholds_the_groups_chain_output_from_that_member_only(
) {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    let beat = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Beat");
    let other = app.add_empty_instrument_track();
    let ids = [app.tracks[beat].id, app.tracks[other].id];
    let group_id = app.group_tracks(&ids).expect("grouped");
    let handle = |app: &SlimphonicApp, id: u64| {
        app.tracks
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .track
            .clone()
    };
    handle(&app, group_id)
        .midi_effects
        .edit(|s| s.push(midi_slot()));
    let withheld = |app: &SlimphonicApp| ids.map(|id| handle(app, id).group_notes_withheld());
    app.publish_midi_notes(4.0);
    assert_eq!(withheld(&app), [false, false], "no Play");
    app.toggle_groovebox_play(ids[0]);
    app.publish_midi_notes(4.0);
    assert_eq!(
        withheld(&app),
        [true, false],
        "the Play takes the Groovebox's instrument"
    );
    app.toggle_groovebox_play(ids[0]);
    app.publish_midi_notes(4.0);
    assert_eq!(withheld(&app), [false, false], "stopped");
}
