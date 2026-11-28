//! The MIDI destination (`track_hierarchy::midi_destination`): every MIDI
//! site (clip playback, live input, the audition, clip-bound CC, lit
//! piano-roll keys) reaches the same instruments, each test run against a
//! single Instrument track and a Group of two.

use super::group_midi_tests::grouped_pair;
use super::*;
use crate::live_events::LiveEvent::{self, NoteOff, NoteOn};
use crate::track_hierarchy::tests::{top, Node};
use crate::track_hierarchy::{midi_destination, MAX_MIDI_DESTINATION};
use crate::TrackKind;

/// One setup: the app, the track a clip is placed on and aimed at, the
/// instruments it must reach, a Samples track, and the clip (a note 60 at
/// beat 1).
struct Case {
    app: SlimphonicApp,
    target: usize,
    instruments: Vec<usize>,
    samples: usize,
    clip: u64,
}

impl Case {
    fn id(&self, idx: usize) -> u64 {
        self.app.tracks[idx].id
    }

    fn focus(&mut self, idx: usize) {
        self.app.selection = crate::Selection::single(self.id(idx));
        self.app.midi.set_routes(self.app.live_routes());
    }

    fn drain(&self, idx: usize) -> Vec<LiveEvent> {
        std::iter::from_fn(|| self.app.tracks[idx].track.pop_live_event()).collect()
    }

    fn lit(&self, note: u8) -> bool {
        lit_handles_for_clip(&self.app.tracks, self.clip)
            .iter()
            .any(|h| h.is_note_active(note))
    }

    fn handle_ptrs(&self, idx: &[usize]) -> Vec<*const crate::audio::TrackHandle> {
        idx.iter()
            .map(|&i| Arc::as_ptr(&self.app.tracks[i].track))
            .collect()
    }
}

fn samples_track(app: &mut SlimphonicApp) -> usize {
    let idx = app.add_empty_instrument_track();
    app.tracks[idx].kind = TrackKind::Sample;
    idx
}

/// A lone Instrument track holding the clip.
fn instrument_case() -> Case {
    let (mut app, _group, _a, _b, clip) = grouped_pair();
    let target = app.add_empty_instrument_track();
    let samples = samples_track(&mut app);
    app.create_midi_instance(target, clip, 0.0);
    Case {
        app,
        target,
        instruments: vec![target],
        samples,
        clip,
    }
}

/// A Group of two Instrument tracks holding the clip.
fn group_case() -> Case {
    let (mut app, group, a, b, clip) = grouped_pair();
    let samples = samples_track(&mut app);
    app.create_midi_instance(group, clip, 0.0);
    Case {
        app,
        target: group,
        instruments: vec![a, b],
        samples,
        clip,
    }
}

fn both() -> [Case; 2] {
    [instrument_case(), group_case()]
}

fn under(id: u64, kind: TrackKind, parent: u64) -> Node {
    Node {
        parent: Some(parent),
        ..top(id, kind)
    }
}

#[test]
fn the_destination_is_an_instrument_itself_or_a_groups_instruments() {
    let nodes = vec![
        top(1, TrackKind::Instrument),
        top(2, TrackKind::Group),
        under(21, TrackKind::Instrument, 2),
        under(22, TrackKind::Instrument, 2),
        top(3, TrackKind::Group),
        under(31, TrackKind::Bus, 3),
        top(4, TrackKind::Bus),
        top(5, TrackKind::Sample),
        top(6, TrackKind::Recording),
        top(7, TrackKind::Automation),
    ];
    assert_eq!(midi_destination(&nodes, 1), vec![1]);
    assert_eq!(midi_destination(&nodes, 2), vec![21, 22]);
    for id in [3, 31, 4, 5, 6, 7, 99] {
        assert!(midi_destination(&nodes, id).is_empty(), "track {id}");
    }
}

#[test]
fn a_destination_is_capped_at_sixteen_instruments() {
    let mut nodes = vec![top(1, TrackKind::Group)];
    nodes.extend((0..20).map(|i| under(100 + i, TrackKind::Instrument, 1)));
    let ids = midi_destination(&nodes, 1);
    assert_eq!(ids.len(), MAX_MIDI_DESTINATION);
    assert_eq!(ids, (100..116).collect::<Vec<u64>>());
    assert_eq!(
        crate::track_hierarchy::midi_destination_uncapped(&nodes, 1).len(),
        20
    );
}

#[test]
fn the_app_hands_out_the_destinations_handles() {
    for case in both() {
        let handles = case.app.note_sink_handles(case.id(case.target));
        let ptrs: Vec<_> = handles.iter().map(Arc::as_ptr).collect();
        assert_eq!(ptrs, case.handle_ptrs(&case.instruments));
    }
}

#[test]
fn live_input_lights_the_clips_keys() {
    for mut case in both() {
        case.focus(case.target);
        assert!(!case.lit(60));
        case.app.midi.receive_for_test(&[0x90, 60, 100]);
        assert!(case.lit(60), "a played key lights");
        case.app.midi.receive_for_test(&[0x80, 60, 0]);
        assert!(!case.lit(60), "a released key goes dark");
    }
}

#[test]
fn a_note_on_one_of_a_groups_instruments_lights_the_key() {
    let case = group_case();
    let lit = lit_handles_for_clip(&case.app.tracks, case.clip);
    let ptrs: Vec<_> = lit.iter().map(Arc::as_ptr).collect();
    assert_eq!(ptrs, case.handle_ptrs(&case.instruments));
    case.app.tracks[case.instruments[1]].track.note_on(62, 90);
    assert!(case.lit(62));
    assert!(!case.app.tracks[case.target].track.is_note_active(62));
}

#[test]
fn a_clip_on_two_tracks_lights_from_both_each_handle_once() {
    let (mut app, group, a, b, clip) = grouped_pair();
    app.create_midi_instance(group, clip, 0.0);
    app.create_midi_instance(a, clip, 8.0);
    let ptrs: Vec<_> = lit_handles_for_clip(&app.tracks, clip)
        .iter()
        .map(Arc::as_ptr)
        .collect();
    let expected: Vec<_> = [a, b]
        .iter()
        .map(|&i| Arc::as_ptr(&app.tracks[i].track))
        .collect();
    assert_eq!(ptrs, expected);
}

#[test]
fn the_audition_plays_the_destination_and_lights_the_keys() {
    for mut case in both() {
        let target = case.app.resolved_preview_track_id(case.clip);
        assert_eq!(target, Some(case.id(case.target)));
        case.app.start_clip_preview(case.clip);
        let handles: Vec<_> = case
            .app
            .clip_preview
            .as_ref()
            .unwrap()
            .handles
            .iter()
            .map(Arc::as_ptr)
            .collect();
        assert_eq!(handles, case.handle_ptrs(&case.instruments));
        case.app.ui_time += 1.0; // 2 beats at 120 bpm: past the note at beat 1
        case.app.step_clip_preview(&egui::Context::default());
        assert!(case.lit(60));
        for &idx in &case.instruments {
            assert_eq!(
                case.drain(idx),
                vec![NoteOn {
                    note: 60,
                    velocity: 100,
                    channel: 0
                }]
            );
        }
        case.app.stop_clip_preview();
        assert!(!case.lit(60));
    }
}

#[test]
fn clip_bound_cc_reaches_every_destination() {
    for mut case in both() {
        let lib_id = case.app.create_automation_clip(4.0);
        let clip = case
            .app
            .midi_library
            .iter_mut()
            .find(|c| c.id == case.clip)
            .unwrap();
        clip.automation_lanes.push(midi_clip::MidiAutomationLane {
            target: midi_clip::MidiAutomationTarget::Cc(74),
            instances: vec![crate::AutomationClipInstance {
                id: 1,
                clip_id: lib_id,
                placement: crate::clip_placement::Placement::at(0.0),
            }],
        });
        let recipients: Vec<u64> = case
            .app
            .resolve_midi_automation()
            .iter()
            .map(|p| p.track_id)
            .collect();
        let expected: Vec<u64> = case.instruments.iter().map(|&i| case.id(i)).collect();
        assert_eq!(recipients, expected);
    }
}

#[test]
fn a_focus_change_releases_every_destination() {
    for mut case in both() {
        case.focus(case.target);
        case.app.midi.receive_for_test(&[0x90, 60, 100]);
        case.focus(case.samples);
        for &idx in &case.instruments {
            assert_eq!(
                case.drain(idx),
                vec![
                    NoteOn {
                        note: 60,
                        velocity: 100,
                        channel: 0
                    },
                    NoteOff {
                        note: 60,
                        channel: 0
                    }
                ]
            );
        }
        assert!(case.drain(case.samples).is_empty());
    }
}

#[test]
fn playback_hands_notes_to_each_destination_and_none_to_a_group() {
    for case in both() {
        case.app.publish_midi_notes(4.0);
        for &idx in &case.instruments {
            let notes: Vec<(u8, f32)> = case.app.tracks[idx]
                .track
                .midi_notes
                .with_published(|s| s.notes().iter().map(|n| (n.note, n.start_beat)).collect());
            assert_eq!(notes, vec![(60, 1.0)]);
        }
        if !case.instruments.contains(&case.target) {
            let group_notes = case.app.tracks[case.target]
                .track
                .midi_notes
                .with_published(|s| s.notes().len());
            assert_eq!(group_notes, 0, "the Group's own handle gets no notes");
        }
    }
}

/// An effect's open editor window changes nothing about where live keys go: the focus track's
/// instruments get them, as with no window open (an effect hears them only through its source).
#[test]
fn live_keys_reach_the_focus_tracks_instruments_with_an_effects_editor_open() {
    let path = crate::plugin_library::bundled_clap("slimphonic_zuiver", "zuiver.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled Zuiver scans")
        .remove(0);
    for mut case in both() {
        let track = case.app.tracks[case.target].track.clone();
        let zuiver = crate::AnyPluginInfo::from_arc(Arc::new(info.clone()));
        case.app.add_effect_to_chain(&track.effects, &zuiver);
        let slot = track.effects.snapshot()[0].clone();
        assert!(slot.has_note_port(), "an effect with a note input");
        slot.show_editor
            .store(true, std::sync::atomic::Ordering::Relaxed);
        case.focus(case.target);
        case.app.midi.receive_for_test(&[0x90, 60, 100]);
        for &idx in &case.instruments {
            assert_eq!(
                case.drain(idx),
                vec![NoteOn {
                    note: 60,
                    velocity: 100,
                    channel: 0
                }]
            );
        }
    }
}

#[test]
fn a_focused_samples_or_bus_track_gets_no_live_notes() {
    for mut case in both() {
        case.focus(case.samples);
        assert!(case.app.live_input_targets().is_empty());
        case.app.midi.receive_for_test(&[0x90, 60, 100]);
        assert!(case.drain(case.samples).is_empty());
        for &idx in &case.instruments {
            assert!(case.drain(idx).is_empty());
        }
        let bus = case.app.add_empty_instrument_track();
        case.app.tracks[bus].kind = TrackKind::Bus;
        case.focus(bus);
        assert!(case.app.live_input_targets().is_empty());
    }
}
