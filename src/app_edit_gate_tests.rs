//! The edit gate (`app_locks.rs`'s `edit_refusal`, `app_freeze.rs`'s `refuse_lane_edit`): a
//! Lane another installation holds refuses its edits with the holder's name, a frozen one still
//! says Unfreeze, and the table of holders follows the lock files. The lane gestures are in
//! `ui/tracks/cut_tool_tests.rs` and `listen_tool_tests.rs`.

use crate::app_clips::{ClipTrim, SelectedClipInstance, TrimPointer};
use crate::app_locks_tests::{edit_song, writer};
use crate::app_midi_links::AutomationTake;
use crate::app_samples::sample_clip_instance_tests::write_test_wav;
use crate::clip_placement::{InstanceDragKind, InstanceDragState};
use crate::collab::locks::{self, Entry, LockFile, State};
use crate::computer_keyboard::KeyboardLayout;
use crate::editor_window::EditorWindow;
use crate::headless_frame::run_frame;
use crate::lane_owner::LaneOwner;
use crate::parameters::{list_parameters, ParameterId, ParameterOwner};
use crate::project::pieces::PieceName;
use crate::project::presence::{self, Seen};
use crate::ui::automation_targets_ui::AutomationTargetsAction;
use crate::ui::panel_probe::find_text;
use crate::ui::tracks::fade_handles::GainEditKind;
use crate::ui::tracks::AutomationPointEdit;
use crate::ui::tracks::GainEdit;
use crate::ui::tracks::{LaneAction, TempoRowOutput};
use crate::{ClipKind, ClipRef, DragPayload, InstrumentKind, SlimphonicApp};
use eframe::egui;
use test_tmp::TestDir;

/// Another installation: any id that is not mine (mine is random and far above this).
pub(crate) const OTHER: u64 = 7;
const HOLDER_TEXT: &str = "studio-pc holds this track's Lane";

/// The other installation's lock file, saying `state` of track `track`'s Lane.
pub(crate) fn plant(rig: &TestDir, piece: PieceName, state: State) {
    let entry = Entry {
        generation: 1,
        state,
        recording: false,
    };
    let file = LockFile {
        host: "studio-pc".into(),
        pieces: [(piece.file(), entry)].into(),
        ..Default::default()
    };
    locks::write(rig.path(), OTHER, &file).unwrap();
}

/// The rows of the fixture: a synth with a MIDI clip, a Sample track with a clip and an
/// Automation track driving the synth's first parameter.
#[derive(Clone, Copy)]
struct Lanes {
    synth: usize,
    sample: usize,
    auto: usize,
}

/// A writer of a saved song with those three lanes; `held` names the one whose Lane another
/// installation holds: planted, then read by the take of an edit, as the app reads.
fn rig(rig: &TestDir, held: Option<fn(&Lanes) -> usize>) -> (SlimphonicApp, Lanes) {
    let (mut app, ids) = writer(rig);
    let sample = app.add_track(InstrumentKind::Sample);
    let wav = rig.join("clip.wav");
    write_test_wav(&wav, 44100, 44100);
    app.create_sample_instance(sample, &wav, 1.0);
    let sample = app.tracks[sample].id;
    // Under the synth, where a knob take of its parameter lands.
    let auto = app.add_automation_for(ids.synth, false).unwrap();
    let first = synth_params(&app, ids.synth)[0];
    let idx = app.tracks.iter().position(|t| t.id == auto).unwrap();
    assert!(app.add_automation_target(idx, first));
    // Adding tracks moves rows: the indices are looked up last.
    let at = |id| app.tracks.iter().position(|t| t.id == id).unwrap();
    let lanes = Lanes {
        synth: at(ids.synth),
        sample: at(sample),
        auto: at(auto),
    };
    if let Some(held) = held {
        plant(
            rig,
            PieceName::Lane(app.tracks[held(&lanes)].id),
            State::Held,
        );
    }
    edit_song(&mut app);
    (app, lanes)
}

/// The parameters of track `id`'s instrument.
fn synth_params(app: &SlimphonicApp, id: u64) -> Vec<ParameterId> {
    let all = list_parameters(&app.tracks, None).into_iter();
    all.map(|p| p.id)
        .filter(|ParameterId::PluginParam(owner, _)| *owner == ParameterOwner::Instrument(id))
        .collect()
}

/// The selection of the placed clip with `kind` on track `idx` (its first).
fn clip_on(app: &SlimphonicApp, idx: usize, kind: ClipKind) -> SelectedClipInstance {
    let track = &app.tracks[idx];
    let id = match kind {
        ClipKind::Midi => track.midi_instances[0].id,
        _ => track.sample_instances[0].id,
    };
    SelectedClipInstance::on_track(track.id, kind, id)
}

/// What a Lane edit would change.
fn lane_of(app: &SlimphonicApp, id: u64) -> String {
    let t = app.tracks.iter().find(|t| t.id == id).unwrap();
    let midi: Vec<_> = (t.midi_instances.iter())
        .map(|i| (i.placement.start_beat, i.placement.length))
        .collect();
    let samples: Vec<_> = (t.sample_instances.iter())
        .map(|i| (i.placement.start_beat, i.placement.length, i.gain_db))
        .collect();
    let auto = (t.automation_instances.len(), t.automation_targets.len());
    format!("{:?}", (&t.name, midi, samples, auto))
}

fn synth(l: &Lanes) -> usize {
    l.synth
}
fn sample(l: &Lanes) -> usize {
    l.sample
}
fn auto(l: &Lanes) -> usize {
    l.auto
}

type Edit = fn(&mut SlimphonicApp, &Lanes);
/// What each row does: its name, the lane held, whether the path posts the text, the edit.
type Row = (&'static str, fn(&Lanes) -> usize, bool, Edit);

#[test]
fn a_lane_another_holds_refuses_its_edits_with_the_holders_name() {
    crate::settings::with_temp_config_home(|| {
        // Each row: the lane held, what it does, whether the path posts the text. The app
        // functions are called directly; the lane gate and the Cut tool are in the Tracks tests.
        let rows: [Row; 6] = [
            ("a Browser drop", synth, true, |app, l| {
                let clip = app.midi_library[0].id;
                app.drop_on_track(l.synth, DragPayload::MidiFromLibrary(clip), 4.0, false);
            }),
            (
                "the gain shift over a selection",
                sample,
                false,
                |app, l| {
                    let clip = clip_on(app, l.sample, ClipKind::Sample);
                    app.clip_selection.single(clip);
                    let (track, instance_id) = (app.tracks[l.sample].id, clip.instance_id);
                    let kind = GainEditKind::Shift(3.0);
                    app.apply_sample_gain_edit(track, GainEdit { instance_id, kind });
                },
            ),
            ("the trim plan", sample, false, |app, l| {
                app.clip_selection
                    .single(clip_on(app, l.sample, ClipKind::Sample));
                app.clip_selection
                    .extend([clip_on(app, l.synth, ClipKind::Midi)]);
                let inst = &app.tracks[l.synth].midi_instances[0];
                let state = InstanceDragState::of_placement(
                    inst.id,
                    &inst.placement,
                    InstanceDragKind::ResizeRight,
                    2.0,
                );
                let owner = LaneOwner::Track(l.synth);
                let trim = |pointer| ClipTrim {
                    owner,
                    kind: ClipKind::Midi,
                    state,
                    pointer,
                };
                app.trim_clips(trim(None));
                let grid = app.snap_grid();
                let (delta_beats, snap) = (-0.5, false);
                app.trim_clips(trim(Some(TrimPointer {
                    delta_beats,
                    grid,
                    snap,
                })));
            }),
            ("an OS file drop", sample, true, |app, l| {
                app.select_track(l.sample);
                let wav =
                    std::env::temp_dir().join(format!("edit_gate_{}.wav", std::process::id()));
                write_test_wav(&wav, 44100, 22050);
                app.land_os_file_drop(vec![wav.clone()]);
                let _ = std::fs::remove_file(wav);
            }),
            ("a knob take", auto, true, |app, l| {
                let target = app.tracks[l.auto].automation_targets[0].id.unwrap();
                let control = app.tracks[l.synth].slot.handle().unwrap().controls[0].clone();
                let samples = vec![(0.0, 10.0), (1.0, 60.0)];
                let take = AutomationTake {
                    pre_take_percent: 0.0,
                    samples,
                    control,
                    last_beat: 2.0,
                };
                app.takes.automation_takes.insert(target, take);
                let (_, warnings) = app.finish_automation_takes();
                warnings.into_iter().for_each(|w| app.status.warn(w));
            }),
            ("the automation targets edit", auto, true, |app, l| {
                let second = synth_params(app, app.tracks[l.synth].id)[1];
                let track = app.tracks[l.auto].id;
                app.apply_automation_targets_edit(track, AutomationTargetsAction::Add(second));
            }),
        ];
        for (n, (what, held, posts, edit)) in rows.into_iter().enumerate() {
            let dir = TestDir::new(&format!("edit_gate_held_{n}"));
            let (mut app, lanes) = rig(&dir, Some(held));
            let at = app.tracks[held(&lanes)].id;
            let before = lane_of(&app, at);
            edit(&mut app, &lanes);
            assert_eq!(
                lane_of(&app, at),
                before,
                "{what}: a held Lane is left alone"
            );
            if posts {
                let held_text = app
                    .status
                    .text()
                    .is_some_and(|t| t.contains("holds this track's Lane"));
                assert!(
                    held_text,
                    "{what}: names the holder, not {:?}",
                    app.status.text()
                );
            }

            let dir = TestDir::new(&format!("edit_gate_mine_{n}"));
            let (mut app, lanes) = rig(&dir, None);
            let at = app.tracks[held(&lanes)].id;
            let before = lane_of(&app, at);
            edit(&mut app, &lanes);
            assert_ne!(lane_of(&app, at), before, "{what}: my Lane is edited");
        }
    });
}

#[test]
fn a_frozen_lane_still_says_unfreeze_and_a_held_lane_still_plays() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("edit_gate_frozen");
        let (mut app, lanes) = rig(&dir, None);
        let idx = lanes.synth;
        app.tracks[idx].frozen = Some(crate::Frozen::stub());
        let ids = [app.tracks[idx].id];
        assert!(app.refuse_lane_edit(idx));
        let name = app.tracks[idx].name.clone();
        assert_eq!(
            app.status.text(),
            Some(&*format!("Unfreeze {name} to edit it"))
        );
        assert!(app.clips_in_beats(&ids, false, 0.0, 1.0).is_empty());

        // A held Lane is no frozen one: its clips still select (box select, Ctrl+A, copy), and
        // a MIDI take stays away from it, silently, as from a frozen one.
        let dir = TestDir::new("edit_gate_held_plays");
        let (mut app, lanes) = rig(&dir, Some(synth));
        let ids = [app.tracks[lanes.synth].id];
        app.select_track(lanes.synth);
        assert!(app.refuse_lane_edit(lanes.synth));
        assert_eq!(app.status.text(), Some(HOLDER_TEXT));
        assert_eq!(app.clips_in_beats(&ids, false, 0.0, 1.0).len(), 1);
        assert!(!app.midi_lane_is_target(ids[0]));
        let dir = TestDir::new("edit_gate_mine_records");
        let (mut app, lanes) = rig(&dir, None);
        app.select_track(lanes.synth);
        assert!(app.midi_lane_is_target(app.tracks[lanes.synth].id));
    });
}

/// A fresh app with one section and one tempo clip (its library clip kept when closed).
fn song_rig() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.add_section_over(0.0, 4.0, Some("A".into()));
    app.add_tempo_clip_at(0.0);
    app.automation_library[0].discard_if_closed_untouched = None;
    app
}

/// Everything the Song piece edits change, and the undo depth.
fn song_state(app: &SlimphonicApp) -> String {
    let clips: Vec<_> = (app.tempo_row.instances.iter())
        .map(|i| (i.id, i.placement.start_beat, i.placement.length))
        .collect();
    let points: Vec<_> = (app.automation_library.iter())
        .map(|c| {
            c.points
                .iter()
                .map(|p| (p.time_beats, p.value))
                .collect::<Vec<_>>()
        })
        .collect();
    format!(
        "{:?}",
        (
            app.key.0,
            (app.time_sig_num, app.tempo_bpm, app.swing.amount),
            &app.sections.list,
            (clips, points),
            app.undo.undo_stack.len(),
            app.renames.clip_rename.target(),
        )
    )
}

/// A tempo row output holding `lane`, and a drop at `drop_at`.
fn row_output(lane: Vec<LaneAction>, drop_at: Option<f32>) -> TempoRowOutput {
    TempoRowOutput {
        lane,
        drop_at,
        ..Default::default()
    }
}

fn select_tempo_clip(app: &mut SlimphonicApp) {
    // A hidden row's selection is inert to the keys.
    app.tempo_row.shown = true;
    let id = app.tempo_row.instances[0].id;
    app.clip_selection
        .single(SelectedClipInstance::on_tempo_row(id));
}

/// What each row does: its name and the edit.
type SongRow = (&'static str, fn(&mut SlimphonicApp));

#[test]
fn the_song_another_holds_refuses_its_edits() {
    crate::settings::with_temp_config_home(|| {
        let rows: [SongRow; 12] = [
            ("the key", |app| {
                let layout = app.keyboard_layout();
                let root = (layout.root + 1) % 12;
                app.set_keyboard_layout(KeyboardLayout { root, ..layout });
            }),
            ("the meter", |app| app.set_time_signature(3, 4)),
            ("a typed tempo", |app| {
                app.edit_start_tempo_from_field(100.0, false)
            }),
            ("tap tempo", |app| {
                // Four taps 0.4 s apart: 150 BPM.
                (0..5).for_each(|n| app.tap_tempo(f64::from(n) * 0.4));
            }),
            ("a new section", |app| {
                app.add_section_over(8.0, 12.0, None);
            }),
            ("removing a section", |app| {
                app.remove_section(app.sections.list[0].id)
            }),
            ("renaming a section", |app| {
                app.rename_section(app.sections.list[0].id, "B".into())
            }),
            ("a new tempo clip", |app| app.add_tempo_clip_at(8.0)),
            ("a tempo clip moved", |app| {
                let instance_id = app.tempo_row.instances[0].id;
                let body = LaneAction::Body {
                    owner: LaneOwner::TempoRow,
                    instance_id,
                    grab_offset_beats: 0.0,
                    start_beat: 8.0,
                    first_frame: true,
                    copy: false,
                };
                app.apply_tempo_row_output(row_output(vec![body], Some(8.0)), false);
            }),
            ("a selected tempo clip deleted", |app| {
                select_tempo_clip(app);
                app.delete_selected_clips();
            }),
            ("a selected tempo clip duplicated", |app| {
                select_tempo_clip(app);
                app.duplicate_selected_clip();
            }),
            ("a selected tempo clip renamed", |app| {
                select_tempo_clip(app);
                (app.browser_active, app.sections.selected) = (false, None);
                app.rename_selection();
            }),
        ];
        for (what, edit) in rows {
            let mut app = song_rig();
            app.save
                .locks
                .others
                .insert(PieceName::Song, "studio-pc".into());
            let (before, refusal) = (song_state(&app), app.edit_refusal(PieceName::Song));
            edit(&mut app);
            assert_eq!(
                song_state(&app),
                before,
                "{what}: a held Song is left alone"
            );
            assert_eq!(
                app.status.text(),
                refusal.as_deref(),
                "{what}: names the holder"
            );

            let mut app = song_rig();
            let before = song_state(&app);
            edit(&mut app);
            assert_ne!(song_state(&app), before, "{what}: my Song is edited");
        }
    });
}

#[test]
fn a_held_song_greys_the_meter_and_swing_and_leaves_the_tempo_menu_open() {
    crate::settings::with_temp_config_home(|| {
        let none = egui::Modifiers::NONE;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: none,
        };
        for held in [false, true] {
            // A context each pass: an open popup would answer the next pass's clicks.
            let ctx = crate::fonts::context();
            ctx.global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
            let frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                run_frame(&ctx, input, |ui| app.draw_top_bar(ui))
            };
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            if held {
                app.save
                    .locks
                    .others
                    .insert(PieceName::Song, "studio-pc".into());
            }
            let reason = app.edit_refusal(PieceName::Song);
            // The cover is the hit-test of the frame after it is drawn.
            frame(&mut app, Vec::new());
            let shown = frame(&mut app, Vec::new());
            let field = find_text(&shown.shapes, "120.0").expect("the tempo field");
            let meter = find_text(&shown.shapes, "4/4").expect("the meter");
            let knob = ctx.read_response(egui::Id::new("swing_knob")).unwrap();
            let amount = app.swing.amount;
            let at = knob.rect.center();
            frame(
                &mut app,
                vec![egui::Event::PointerMoved(at), press(at, true)],
            );
            let to = at - egui::vec2(0.0, 30.0);
            frame(&mut app, vec![egui::Event::PointerMoved(to)]);
            frame(&mut app, vec![press(to, false)]);
            frame(&mut app, Vec::new());
            assert_eq!(app.swing.amount != amount, !held, "swing, held: {held}");

            // The meter's list opens on a click unless greyed; the hover says why.
            frame(&mut app, vec![egui::Event::PointerMoved(meter.center())]);
            frame(&mut app, Vec::new());
            let hover = frame(&mut app, Vec::new());
            let said = reason
                .as_deref()
                .is_some_and(|r| find_text(&hover.shapes, r).is_some());
            assert_eq!(said, held, "the hover reason, held: {held}");
            let at = meter.center();
            frame(&mut app, vec![press(at, true)]);
            frame(&mut app, vec![press(at, false)]);
            let open = frame(&mut app, Vec::new());
            let listed = find_text(&open.shapes, "3/4").is_some();
            assert_eq!(listed, !held, "the meter's list opens, held: {held}");

            // The tempo field is not covered: its menu keeps its per-machine entries.
            let at = field.center();
            let right = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: none,
            };
            frame(&mut app, vec![egui::Event::PointerMoved(at), right(true)]);
            frame(&mut app, vec![right(false)]);
            let menu = frame(&mut app, Vec::new());
            let entry = find_text(&menu.shapes, "Show tempo row");
            assert!(entry.is_some(), "the tempo menu opens, held: {held}");
        }
    });
}

#[test]
fn the_table_follows_the_lock_files() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("edit_gate_table");
        let (mut app, ids) = writer(&dir);
        let lane = PieceName::Lane(ids.synth);
        assert!(app.save.locks.others.is_empty());

        // Becoming the writer reads: a read-only window is not gated, "Open anyway" is read.
        plant(&dir, lane, State::Held);
        app.save.read_only = Some(Seen::Open("elsewhere".into()));
        edit_song(&mut app);
        assert_eq!(app.edit_refusal(lane), None);
        app.open_anyway();
        assert_eq!(app.edit_refusal(lane).as_deref(), Some(HOLDER_TEXT));
        assert_eq!(
            crate::settings::load_collaborator_id(),
            None,
            "no take, no id"
        );

        // While something is held the folder is read every POLL_SECS, and the repaint waits no
        // longer; the holder's file saying free ends it within one poll.
        plant(&dir, lane, State::Free);
        app.ui_time += presence::POLL_SECS - 1.0;
        assert!(app.presence_frame().unwrap() <= presence::POLL_SECS);
        assert!(app.edit_refusal(lane).is_some(), "not yet due");
        app.ui_time += 1.0;
        app.presence_frame();
        assert_eq!(app.edit_refusal(lane), None);
        assert_eq!(
            crate::settings::load_collaborator_id(),
            None,
            "a poll takes nothing"
        );

        // No poll while nothing is held; leaving empties the table.
        plant(&dir, lane, State::Held);
        app.ui_time += presence::POLL_SECS;
        app.presence_frame();
        assert_eq!(app.edit_refusal(lane), None, "an empty table never polls");
        app.save.locks.others.insert(lane, "studio-pc".into());
        app.leave_presence();
        assert!(app.save.locks.others.is_empty());
    });
}

/// The library clips of the Clip tests: two of each kind but Automation, named out of order, and a
/// tempo clip.
struct World {
    midi: u64,
    sample: u64,
    sample2: u64,
    auto: u64,
    tempo: u64,
}

fn clip_world(dir: &TestDir) -> (SlimphonicApp, World) {
    let (mut app, lanes) = rig(dir, None);
    let wav = dir.join("clip2.wav");
    write_test_wav(&wav, 44100, 22050);
    app.create_sample_instance(lanes.sample, &wav, 4.0);
    // Clips still empty are discarded when their editor closes.
    app.midi_library[0].discard_if_closed_empty = false;
    app.create_kept_midi_clip(None);
    let auto = app.create_automation_clip(4.0);
    app.automation_library[0].discard_if_closed_untouched = None;
    for (time, value) in [(1.0, 0.2), (2.0, 0.4), (3.0, 0.6)] {
        app.insert_automation_point(auto, time, value);
    }
    // Placed on the Automation track and in the first MIDI clip's own lane.
    let placed = || crate::AutomationClipInstance {
        id: crate::app_state::new_id(),
        clip_id: auto,
        placement: crate::clip_placement::Placement::at(0.0),
    };
    let on_lane = app
        .tracks
        .iter_mut()
        .find(|t| !t.automation_targets.is_empty());
    on_lane.unwrap().automation_instances.push(placed());
    app.midi_library[0]
        .automation_lanes
        .push(crate::midi_clip::MidiAutomationLane {
            target: crate::midi_clip::MidiAutomationTarget::ModWheel,
            instances: vec![placed()],
        });
    app.add_tempo_clip_at(0.0);
    let tempo = app.automation_library[1].id;
    app.automation_library[1].discard_if_closed_untouched = None;
    app.close_editor();
    // Out of order for the sorts, one letter group for the group rename.
    app.midi_library[0].name = "b".into();
    app.midi_library[1].name = "a".into();
    app.sample_library[0].name = "Take 01b".into();
    app.sample_library[1].name = "Take 01a".into();
    app.sample_library[0].tempo_bpm = Some(100.0);
    let (midi, sample) = (app.midi_library[0].id, app.sample_library[0].id);
    let sample2 = app.sample_library[1].id;
    (
        app,
        World {
            midi,
            sample,
            sample2,
            auto,
            tempo,
        },
    )
}

/// What a Clip edit would change, the undo depth and the rename popup's target.
fn clips_state(app: &SlimphonicApp) -> String {
    let midi: Vec<_> = app.midi_library.iter().map(|c| (c.id, &c.name)).collect();
    let samples: Vec<_> = (app.sample_library.iter())
        .map(|c| (c.id, &c.name, c.tempo_bpm, c.color_override))
        .collect();
    let auto: Vec<_> = (app.automation_library.iter())
        .map(|c| {
            let points = c.points.iter().map(|p| (p.id, p.time_beats, p.value));
            (c.id, &c.name, points.collect::<Vec<_>>())
        })
        .collect();
    let (undo, popup) = (app.undo.undo_stack.len(), app.renames.clip_rename.target());
    format!("{:?}", (midi, samples, auto, undo, popup))
}

/// What each row does: its name, the clip whose piece is held and the edit.
type ClipRow = (
    &'static str,
    fn(&World) -> ClipRef,
    fn(&mut SlimphonicApp, &World),
);

#[test]
fn a_clip_another_holds_refuses_its_edits() {
    crate::settings::with_temp_config_home(|| {
        let midi = |w: &World| ClipRef::Midi(w.midi);
        let sample = |w: &World| ClipRef::Sample(w.sample);
        let sample2 = |w: &World| ClipRef::Sample(w.sample2);
        let auto = |w: &World| ClipRef::Automation(w.auto);
        let tempo = |w: &World| ClipRef::Automation(w.tempo);
        // A refusal is `Ok`: an `Err` would overwrite the holder's text in the name field.
        fn ok(renamed: Result<(), ()>) {
            assert!(renamed.is_ok());
        }
        let rows: [ClipRow; 16] = [
            ("a colour", sample, |a, w| {
                a.set_clip_color(ClipRef::Sample(w.sample), Some(egui::Color32::RED))
            }),
            ("the sample sort", midi, |a, _| a.sort_sample_library()),
            ("the clip sort", auto, |a, _| a.sort_clip_libraries()),
            ("the clip sort under a held Song", tempo, |a, _| {
                a.sort_clip_libraries()
            }),
            ("a MIDI rename", midi, |a, w| {
                ok(a.rename_midi_clip(w.midi, "z"))
            }),
            ("a sample rename", sample, |a, w| {
                ok(a.rename_sample_clip(w.sample, "z"))
            }),
            ("an automation rename", auto, |a, w| {
                ok(a.rename_automation_clip(w.auto, "z"))
            }),
            ("a group rename", sample2, |a, _| {
                ok(a.rename_sample_group("Take 01", "B 02"))
            }),
            ("a MIDI delete", midi, |a, w| a.delete_midi_clip(w.midi)),
            ("a sample delete", sample, |a, w| {
                a.delete_sample_clip(w.sample)
            }),
            ("an automation delete", auto, |a, w| {
                a.delete_automation_clip(w.auto)
            }),
            ("halve tempo", sample, |a, w| {
                a.scale_sample_tempo(w.sample, 0.5)
            }),
            ("detect tempo", sample, |a, w| {
                a.detect_sample_tempo(w.sample)
            }),
            ("a point inserted", auto, |a, w| {
                let (clip_id, time_beats, value) = (w.auto, 0.5, 0.9);
                let edit = AutomationPointEdit::Insert {
                    clip_id,
                    time_beats,
                    value,
                };
                a.apply_automation_point_edit(edit);
            }),
            ("a point erased", auto, |a, w| {
                let clip = a.automation_library.iter().find(|c| c.id == w.auto);
                a.erase_automation_point(w.auto, clip.unwrap().points[1].id);
            }),
            ("the rename popup", midi, |a, w| {
                a.start_clip_rename(ClipRef::Midi(w.midi), "b".into(), None)
            }),
        ];
        for (n, (what, held, edit)) in rows.into_iter().enumerate() {
            let dir = TestDir::new(&format!("edit_gate_clip_held_{n}"));
            let (mut app, w) = clip_world(&dir);
            let piece = app.clip_piece(held(&w));
            app.save.locks.others.insert(piece, "studio-pc".into());
            let (before, refusal) = (clips_state(&app), app.edit_refusal(piece));
            edit(&mut app, &w);
            assert_eq!(
                clips_state(&app),
                before,
                "{what}: a held clip is left alone"
            );
            assert_eq!(
                app.status.text(),
                refusal.as_deref(),
                "{what}: names the holder"
            );

            let dir = TestDir::new(&format!("edit_gate_clip_mine_{n}"));
            let (mut app, w) = clip_world(&dir);
            let before = clips_state(&app);
            edit(&mut app, &w);
            assert_ne!(clips_state(&app), before, "{what}: my clip is edited");
        }
    });
}

#[test]
fn an_editor_on_a_held_clip_does_not_open_and_an_open_one_closes() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("edit_gate_clip_editors");
        let (mut app, w) = clip_world(&dir);
        let rolls = (EditorWindow::PianoRoll(w.midi), PieceName::Clip(w.midi));
        let lanes = (EditorWindow::Automation(w.auto), PieceName::Clip(w.auto));
        for ((window, piece), (other, _)) in [(rolls, lanes), (lanes, rolls)] {
            let open = |app: &SlimphonicApp, which| app.open_editor_window() == Some(which);
            for pinned in [false, true] {
                plant(&dir, piece, State::Free);
                app.reread_others();
                app.open_editor(window);
                app.editor_pins.set(window, pinned);
                assert!(open(&app, window), "{window:?}: free, it opens");
                plant(&dir, piece, State::Held);
                // The take of an edit reads the locks too (once: a Song I hold is not retaken).
                if pinned && window == rolls.0 {
                    edit_song(&mut app);
                } else {
                    app.reread_others();
                }
                assert!(
                    app.open_editor_window().is_none(),
                    "{window:?}: held, closes"
                );
                assert_eq!(app.status.text(), app.edit_refusal(piece).as_deref());
                app.status.clear();
                app.open_editor(window);
                assert!(app.open_editor_window().is_none(), "{window:?}: stays shut");
                assert_eq!(app.status.text(), app.edit_refusal(piece).as_deref());
                app.editor_pins.set(window, false);
            }
            // Refused at open, the editor already open stays.
            app.open_editor(other);
            app.open_editor(window);
            assert!(open(&app, other), "{window:?}: the other editor stays open");
            app.close_all_editors();
            plant(&dir, piece, State::Free);
            app.reread_others();
        }
    });
}

/// Two instrument lanes with two MIDI clips each, all four selected, the first lane's first.
fn two_lanes(dir: &TestDir) -> (SlimphonicApp, [u64; 2]) {
    let (mut app, lanes) = rig(dir, None);
    // Clips still empty are discarded when the next editor opens.
    app.midi_library[0].discard_if_closed_empty = false;
    app.add_track(InstrumentKind::TriadicSynth);
    let (clip, b) = (app.midi_library[0].id, app.tracks.len() - 1);
    let ids = [app.tracks[lanes.synth].id, app.tracks[b].id];
    app.create_midi_instance(b, clip, 0.3);
    app.create_midi_instance(lanes.synth, clip, 4.3);
    app.create_midi_instance(b, clip, 4.3);
    let mut selection = Vec::new();
    for id in ids {
        let t = app.tracks.iter().find(|t| t.id == id).unwrap();
        let on =
            |i: &crate::MidiClipInstance| SelectedClipInstance::on_track(id, ClipKind::Midi, i.id);
        selection.extend(t.midi_instances.iter().map(on));
    }
    app.clip_selection.replace(selection);
    app.playhead_beats = 1.0;
    (app, ids)
}

/// The free lane's first clip dragged, with its whole selected set, to `beat`.
fn drop_set_on_free_lane(app: &mut SlimphonicApp, ids: [u64; 2], beat: f32) {
    let free = app.tracks.iter().position(|t| t.id == ids[1]).unwrap();
    let id = app.tracks[free].midi_instances[0].id;
    app.drop_clip_set(
        ClipKind::Midi,
        &LaneOwner::Track(free),
        id,
        0.0,
        beat,
        false,
    );
}

#[test]
fn a_selection_with_one_held_lane_acts_on_the_rest_and_names_the_skipped() {
    crate::settings::with_temp_config_home(|| {
        type Act = fn(&mut SlimphonicApp, [u64; 2]);
        let rows: [(&str, Act); 9] = [
            ("delete", |a, _| _ = a.delete_selected_clips()),
            ("cut", |a, _| _ = a.cut_selected_clips()),
            ("duplicate", |a, _| _ = a.duplicate_selected_clip()),
            ("consolidate", |a, _| _ = a.consolidate_selected_clips()),
            ("quantize", |a, _| _ = a.quantize_selected_clips_start()),
            ("nudge", |a, _| _ = a.nudge_selected_clips(1.0)),
            ("split at the playhead", |a, _| {
                _ = a.split_selected_clips_at_playhead()
            }),
            ("paste", |a, ids| {
                a.copy_selected_clips();
                a.select_track(a.tracks.iter().position(|t| t.id == ids[0]).unwrap());
                a.playhead_beats = 8.0;
                a.paste_clips_at_playhead();
            }),
            ("a set move", |a, ids| drop_set_on_free_lane(a, ids, 6.0)),
        ];
        let state = |app: &SlimphonicApp, ids: [u64; 2]| {
            let lanes = ids.map(|id| lane_of(app, id));
            (lanes, app.undo.undo_stack.len())
        };
        for (what, act) in rows {
            for all_held in [false, true] {
                let dir = TestDir::new("edit_gate_selection");
                let (mut app, ids) = two_lanes(&dir);
                let held = if all_held { &ids[..] } else { &ids[..1] };
                for id in held {
                    app.save
                        .locks
                        .others
                        .insert(PieceName::Lane(*id), "studio-pc".into());
                }
                let refusal = app.edit_refusal(PieceName::Lane(ids[0])).unwrap();
                let before = state(&app, ids);
                act(&mut app, ids);
                let after = state(&app, ids);
                let name = &app.tracks.iter().find(|t| t.id == ids[0]).unwrap().name;
                assert_eq!(
                    after.0[0], before.0[0],
                    "{what}: the held lane is left alone"
                );
                if all_held {
                    assert_eq!(after, before, "{what}: nothing happens");
                    assert_eq!(app.status.text(), Some(&*refusal), "{what}: the plain text");
                } else {
                    assert_ne!(after.0[1], before.0[1], "{what}: the free lane is edited");
                    assert_eq!(after.1, before.1 + 1, "{what}: one undo step");
                    let skipped = format!("Skipped {name} (held by studio-pc)");
                    assert_eq!(
                        app.status.text(),
                        Some(&*skipped),
                        "{what}: says what it skipped"
                    );
                }
                if what == "cut" {
                    let copied = if all_held { 0 } else { 2 };
                    assert_eq!(
                        app.clip_clipboard.len(),
                        copied,
                        "{what}: only what was cut"
                    );
                }
            }
        }
        // A press on the free lane's clip copies the free lane's clips alone, one step.
        let dir = TestDir::new("edit_gate_selection_drag");
        let (mut app, ids) = two_lanes(&dir);
        app.save
            .locks
            .others
            .insert(PieceName::Lane(ids[0]), "studio-pc".into());
        let free = app.tracks.iter().find(|t| t.id == ids[1]).unwrap();
        let pressed =
            SelectedClipInstance::on_track(ids[1], ClipKind::Midi, free.midi_instances[0].id);
        let steps = app.undo.undo_stack.len();
        assert!(app.duplicate_selection_for_drag(pressed).is_some());
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        assert_eq!(
            app.clip_selection.iter().count(),
            2,
            "the copies of the free lane's two"
        );

        // A skipped clip at beat 0 does not clamp the set's move; one of the free lane's clips
        // moves to where it was dropped.
        let dir = TestDir::new("edit_gate_selection_beat0");
        let (mut app, ids) = two_lanes(&dir);
        app.save
            .locks
            .others
            .insert(PieceName::Lane(ids[0]), "studio-pc".into());
        drop_set_on_free_lane(&mut app, ids, 0.2);
        let moved = &app.tracks[app.tracks.len() - 1].midi_instances[0];
        assert!((moved.placement.start_beat - 0.2).abs() < 1e-4);

        // A paste whose clips go to a held lane and a missing row says the gate's text alone.
        let dir = TestDir::new("edit_gate_selection_paste");
        let (mut app, ids) = two_lanes(&dir);
        let lane = PieceName::Lane(ids[1]);
        app.save.locks.others.insert(lane, "studio-pc".into());
        app.copy_selected_clips();
        app.select_track(app.tracks.len() - 1);
        assert_eq!(app.paste_clips_at_playhead(), (0, 0));
        assert_eq!(app.status.text(), app.edit_refusal(lane).as_deref());

        // The tempo row first and a held lane: two skipped, the first named. They stay selected,
        // and after an undone cut a Delete leaves no stale id selected.
        let dir = TestDir::new("edit_gate_selection_more");
        let (mut app, ids) = two_lanes(&dir);
        app.add_tempo_clip_at(0.0);
        app.tempo_row.shown = true;
        let tempo = SelectedClipInstance::on_tempo_row(app.tempo_row.instances[0].id);
        let rest = app.clip_selection.iter().copied().collect::<Vec<_>>();
        app.clip_selection.replace([vec![tempo], rest].concat());
        for piece in [PieceName::Song, PieceName::Lane(ids[0])] {
            app.save.locks.others.insert(piece, "studio-pc".into());
        }
        app.delete_selected_clips();
        let line = "Skipped the tempo row and 1 more (held by others)";
        assert_eq!(app.status.text(), Some(line));
        assert_eq!(
            app.clip_selection.iter().count(),
            3,
            "the skipped stay selected"
        );
        app.save.locks.others.clear();
        app.split_selected_clips_at_playhead();
        app.undo();
        app.delete_selected_clips();
        assert_eq!(
            app.clip_selection.iter().count(),
            0,
            "nothing stale survives"
        );
    });
}

/// The Lane of the first track `has` is true of.
fn lane_with(app: &SlimphonicApp, has: fn(&crate::Track) -> bool) -> PieceName {
    PieceName::Lane(app.tracks.iter().find(|t| has(t)).unwrap().id)
}

#[test]
fn a_clip_delete_is_refused_when_a_holder_owns_a_lane_that_places_it() {
    crate::settings::with_temp_config_home(|| {
        // Row n deletes by the kind of its clip and holds its n-th piece: the lane that places it.
        let names = [
            "a MIDI clip",
            "a sample clip",
            "an automation clip",
            "its own MIDI lane",
        ];
        let delete = |a: &mut SlimphonicApp, n, w: &World| match n {
            0 => a.delete_midi_clip(w.midi),
            1 => a.delete_sample_clip(w.sample),
            _ => a.delete_automation_clip(w.auto),
        };
        for (n, what) in names.into_iter().enumerate() {
            for held in [true, false].into_iter().filter(|&h| h || n == 3) {
                let dir = TestDir::new(&format!("edit_gate_clip_delete_{n}_{held}"));
                let (mut app, w) = clip_world(&dir);
                let piece = [
                    lane_with(&app, |t| !t.midi_instances.is_empty()),
                    lane_with(&app, |t| !t.sample_instances.is_empty()),
                    lane_with(&app, |t| !t.automation_instances.is_empty()),
                    PieceName::Clip(w.midi),
                ][n];
                if held {
                    app.save.locks.others.insert(piece, "studio-pc".into());
                }
                let (before, refusal) = (clips_state(&app), app.edit_refusal(piece));
                delete(&mut app, n, &w);
                assert_eq!(clips_state(&app) == before, held, "{what}: held {held}");
                let named = app.status.text() == refusal.as_deref();
                assert!(named || !held, "{what}: names the holder");
            }
        }
        // A frozen track's placements still go with the clip.
        let dir = TestDir::new("edit_gate_clip_delete_frozen");
        let (mut app, w) = clip_world(&dir);
        let at = app
            .tracks
            .iter()
            .position(|t| !t.sample_instances.is_empty());
        app.tracks[at.unwrap()].frozen = Some(crate::Frozen::stub());
        let before = clips_state(&app);
        app.delete_sample_clip(w.sample);
        assert_ne!(clips_state(&app), before, "a frozen lane does not refuse");
    });
}
