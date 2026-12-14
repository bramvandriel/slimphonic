//! The piece watch (`app_pieces_watch.rs`): each edit lists exactly its pieces, what the plugin
//! hash skips lists nothing, a save is not an edit, a render and an unwatched song are not
//! looked at, and the clip cache and the retract rule do their part. A look is driven by
//! calling `watch_pieces` after each edit, as the poll does. The Freeze half of the render
//! guard is not tested (too heavy a fixture).

use crate::app_state::SaveTier;
use crate::edit_history::{note_edit, note_view_change};
use crate::midi_clip::{MidiNote, PitchView};
use crate::parameters::{strip, ParameterId, ParameterOwner};
use crate::project::pieces::{clip_file, lane_file, sound_file, MASTER_FILE, SONG_FILE};
use crate::{InstrumentKind, InstrumentSlot, SlimphonicApp};
use test_tmp::TestDir;

/// The ids of the fixture's tracks and clip, and what a row adds.
#[derive(Default)]
pub(super) struct Ids {
    bus: u64,
    pub(super) synth: u64,
    other: u64,
    clip: u64,
    instance: u64,
    added: u64,
    section: u64,
}

fn at(app: &SlimphonicApp, id: u64) -> usize {
    app.tracks.iter().position(|t| t.id == id).unwrap()
}

/// A saved song (two Buses, a synth with a clip placed) whose first look has been taken.
pub(super) fn saved_song(rig: &TestDir) -> (SlimphonicApp, Ids) {
    let mut app = SlimphonicApp::for_test();
    let [bus, synth, other] = [
        InstrumentKind::Bus,
        InstrumentKind::TriadicSynth,
        InstrumentKind::Bus,
    ]
    .map(|kind| {
        let index = app.add_track(kind);
        app.tracks[index].id
    });
    let index = at(&app, synth);
    let clip = app.create_midi_clip(Some(index));
    app.create_midi_instance(index, clip, 0.0);
    let instance = app.tracks[index].midi_instances[0].id;
    app.save_project_as(rig.to_path_buf()).expect("save");
    app.watch_pieces(false);
    let ids = Ids {
        bus,
        synth,
        other,
        clip,
        instance,
        ..Default::default()
    };
    (app, ids)
}

/// What an edit did: the revision moves as an undo step moves it, then a look.
fn listed(app: &mut SlimphonicApp) -> Vec<String> {
    note_edit();
    app.watch_pieces(false);
    std::mem::take(&mut app.save.pieces.changed)
}

pub(super) fn nudge(app: &SlimphonicApp, id: u64) {
    let InstrumentSlot::Plugin(handle) = &app.tracks[at(app, id)].slot else {
        panic!("a plugin instrument");
    };
    let control = &handle.controls[0];
    let at_max = control.value.get() == control.max();
    control
        .value
        .set(if at_max { control.min() } else { control.max() });
}

/// The instrument plugin of track `id` marks its own state changed.
fn mark_dirty(app: &SlimphonicApp, id: u64) {
    app.tracks[at(app, id)]
        .track
        .instrument_readouts()
        .mark_state_dirty();
}

type Edit = fn(&mut SlimphonicApp, &mut Ids);
type Pieces = fn(&Ids) -> Vec<String>;

#[test]
fn each_edit_lists_exactly_its_pieces() {
    let rows: [(&str, Edit, Pieces); 18] = [
        (
            "a knob",
            |app, ids| nudge(app, ids.synth),
            |i| vec![sound_file(i.synth)],
        ),
        (
            "a mute",
            |app, ids| {
                let track = at(app, ids.other);
                app.tracks[track].muted = true;
            },
            |i| vec![sound_file(i.other)],
        ),
        (
            "a clip moved",
            |app, ids| {
                let track = at(app, ids.synth);
                app.move_midi_instance(track, ids.instance, track, 4.0, false);
            },
            |i| vec![lane_file(i.synth)],
        ),
        (
            "a note edit",
            |app, _| {
                app.midi_library[0].notes.push(MidiNote {
                    id: 1,
                    note: 60,
                    start_beat: 0.0,
                    length_beats: 1.0,
                    velocity: 90,
                    release_velocity: 64,
                    expressions: Vec::new(),
                });
            },
            |i| vec![clip_file(i.clip)],
        ),
        (
            "a loop marker",
            |app, _| app.midi_library[0].set_loop_markers(0.0, 2.0),
            |i| vec![clip_file(i.clip)],
        ),
        (
            "a track renamed",
            |app, ids| app.rename_tracks(&[at(app, ids.other)], "Renamed"),
            |i| vec![lane_file(i.other)],
        ),
        (
            "that rename undone",
            |app, _| app.undo(),
            |i| vec![lane_file(i.other)],
        ),
        (
            "the tempo",
            |app, _| app.tempo_bpm = 99.0,
            |_| vec![SONG_FILE.to_string()],
        ),
        (
            "a section added",
            |app, ids| ids.section = app.add_section_at(0.0).unwrap(),
            |_| vec![SONG_FILE.to_string()],
        ),
        (
            "a section renamed",
            |app, ids| app.rename_section(ids.section, "Verse".to_string()),
            |_| vec![SONG_FILE.to_string()],
        ),
        (
            "the master volume",
            |app, _| app.master_volume = 50.0,
            |_| vec![MASTER_FILE.to_string()],
        ),
        (
            "a track added in the middle",
            |app, ids| {
                let index = app.add_track(InstrumentKind::Bus);
                ids.added = app.tracks[index].id;
                let track = app.tracks.pop().unwrap();
                app.tracks.insert(1, track);
            },
            |i| vec![sound_file(i.added), lane_file(i.added)],
        ),
        (
            "that track deleted",
            |app, ids| app.delete_tracks(&[ids.added], false),
            |i| vec![sound_file(i.added), lane_file(i.added)],
        ),
        (
            "a plugin's own state edit",
            |app, ids| mark_dirty(app, ids.synth),
            |i| vec![sound_file(i.synth)],
        ),
        ("a solo", |app, _| app.tracks[0].solo = true, |_| vec![]),
        ("a fold", |app, _| app.tracks[0].folded = true, |_| vec![]),
        (
            "the loop range",
            |app, _| app.song_loop.range = crate::loop_range::LoopRange::new(4.0, 12.0),
            |_| vec![],
        ),
        (
            "the piano roll's tab",
            |app, _| {
                app.midi_library[0].pitch_view = PitchView::Scale;
                note_view_change();
            },
            |_| vec![],
        ),
    ];
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("watch_edits");
        let (mut app, mut ids) = saved_song(&rig);
        for (label, edit, pieces) in rows {
            edit(&mut app, &mut ids);
            let mut want = pieces(&ids);
            want.sort();
            assert_eq!(listed(&mut app), want, "{label}");
        }
    });
}

#[test]
fn automation_playing_a_knob_lists_nothing() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("watch_automation");
        let (mut app, ids) = saved_song(&rig);
        let lane = app.add_automation_track();
        for target in [
            ParameterId::PluginParam(ParameterOwner::Instrument(ids.synth), 0),
            ParameterId::PluginParam(ParameterOwner::TrackStrip(ids.bus), strip::VOLUME),
            ParameterId::PluginParam(ParameterOwner::TrackStrip(ids.bus), strip::INPUT_GAIN),
            ParameterId::PluginParam(ParameterOwner::TrackStrip(ids.bus), strip::INPUT_PAN),
        ] {
            assert!(app.add_automation_target(lane, target));
        }
        listed(&mut app);
        // The song plays: automation writes the cells, with no edit of the user's.
        nudge(&app, ids.synth);
        let bus = &app.tracks[at(&app, ids.bus)].track;
        bus.set_output_gain(37.0);
        bus.set_input_gain(41.0);
        bus.set_input_pan(13.0);
        app.watch_pieces(true);
        assert!(app.save.pieces.changed.is_empty());
        app.tempo_bpm = 99.0;
        assert_eq!(listed(&mut app), [SONG_FILE]);
    });
}

#[test]
fn a_reset_makes_the_next_look_a_baseline() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("watch_reset");
        let other = TestDir::new("watch_reset_other");
        let (mut app, _) = saved_song(&rig);
        app.tempo_bpm = 99.0;
        app.save_project_as(other.to_path_buf()).expect("save as");
        assert!(listed(&mut app).is_empty(), "Save As into another folder");
        app.tempo_bpm = 98.0;
        app.open_project(rig.to_path_buf()).expect("open");
        assert!(listed(&mut app).is_empty(), "Open");
    });
}

#[test]
fn a_save_between_two_looks_lists_nothing() {
    type Setup = fn(&mut SlimphonicApp, &Ids, &TestDir);
    let rows: [(&str, Setup); 2] = [
        ("a plugin's state edit", |app, ids, _| {
            mark_dirty(app, ids.synth)
        }),
        ("a sample from outside the song", |app, _, outside| {
            let wav = outside.join("tone.wav");
            wav_writer::write_wav_f32(&wav, 1, 48_000, &[0.25; 480]).unwrap();
            app.save.samples = crate::project::SamplesChoice::Collect;
            let track = app.add_track(InstrumentKind::Sample);
            app.create_sample_instance(track, &wav, 0.0).unwrap();
        }),
    ];
    crate::settings::with_temp_config_home(|| {
        for (label, setup) in rows {
            let rig = TestDir::new("watch_save");
            let outside = TestDir::new("watch_outside");
            let (mut app, ids) = saved_song(&rig);
            setup(&mut app, &ids, &outside);
            app.save_project(SaveTier::Manual).expect("save");
            assert!(
                !app.save.pieces.changed.is_empty(),
                "{label}: the edit before the save"
            );
            app.tempo_bpm = 99.0;
            assert_eq!(listed(&mut app), [SONG_FILE], "{label}");
        }
    });
}

#[test]
fn a_render_is_not_looked_at_and_leaves_nothing_listed() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("watch_render");
        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(eframe::egui::Context::default(), Some(engine), None);
        app.add_track(InstrumentKind::Bus);
        app.save_project_as(rig.to_path_buf()).expect("save");
        app.watch_pieces(false);
        crate::app_transport::keep_awake_tests::start_export(&mut app, &rig);
        let looked = app.save.pieces.pair;
        app.tempo_bpm = 99.0;
        assert!(listed(&mut app).is_empty());
        assert_eq!(app.save.pieces.pair, looked, "no look while it renders");
        assert!(app.abandon_export());
        assert_eq!(listed(&mut app), [SONG_FILE], "the edit is found after it");
    });
}

#[test]
fn an_unsaved_or_read_only_song_is_not_watched() {
    crate::settings::with_temp_config_home(|| {
        let mut unsaved = SlimphonicApp::for_test();
        unsaved.add_track(InstrumentKind::Bus);
        assert!(listed(&mut unsaved).is_empty());
        assert!(unsaved.save.pieces.pair.is_none());

        let rig = TestDir::new("watch_read_only");
        let (mut app, _) = saved_song(&rig);
        app.save.read_only = Some(crate::project::presence::Seen::Open("elsewhere".into()));
        app.tempo_bpm = 99.0;
        let looked = app.save.pieces.pair;
        assert!(listed(&mut app).is_empty());
        assert_eq!(app.save.pieces.pair, looked);
    });
}

#[test]
fn an_unchanged_clip_is_not_encoded_again() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("watch_cache");
        let (mut app, ids) = saved_song(&rig);
        // A hash the cache holds for the clip's current key is trusted: the Clip piece names it.
        let mids = &mut app.save.pieces.mids;
        mids.get_mut(&ids.clip).unwrap().1 = "cached".to_string();
        app.watch_pieces(true);
        assert_eq!(app.save.pieces.changed, [clip_file(ids.clip)]);
        // A moved key encodes the clip again: the cache holds the real hash.
        app.midi_library[0].set_loop_markers(0.0, 2.0);
        app.watch_pieces(true);
        assert_ne!(app.save.pieces.mids[&ids.clip].1, "cached");
        assert_eq!(app.save.pieces.changed, [clip_file(ids.clip)]);
    });
}

#[test]
fn a_retracted_step_does_not_hide_the_next_edit() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("watch_retract");
        let (mut app, ids) = saved_song(&rig);
        let track = at(&app, ids.other);
        let mark = app.undo_mark();
        app.rename_tracks(&[track], "First");
        app.watch_pieces(false);
        app.save.pieces.changed.clear();
        app.retract_to(mark);
        assert!(!app.differs_from_saved(), "a retraction is not an edit");
        // Without the rule the revision is back where it was and this edit lands on the number
        // the look saw.
        app.rename_tracks(&[track], "Second");
        app.watch_pieces(false);
        assert_eq!(app.save.pieces.changed, [lane_file(ids.other)]);
    });
}
