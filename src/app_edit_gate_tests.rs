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
use crate::headless_frame::run_frame;
use crate::lane_owner::LaneOwner;
use crate::parameters::{list_parameters, ParameterId, ParameterOwner};
use crate::project::pieces::{lane_file, PieceName};
use crate::project::presence::{self, Seen};
use crate::ui::automation_targets_ui::AutomationTargetsAction;
use crate::ui::panel_probe::find_text;
use crate::ui::tracks::fade_handles::GainEditKind;
use crate::ui::tracks::GainEdit;
use crate::ui::tracks::{AutomationPointEdit, LaneAction, StartTempoDrag, TempoRowOutput};
use crate::{ClipKind, DragPayload, InstrumentKind, SlimphonicApp};
use eframe::egui;
use test_tmp::TestDir;

/// Another installation: any id that is not mine (mine is random and far above this).
const OTHER: u64 = 7;
const HOLDER_TEXT: &str = "studio-pc holds this track's Lane";

/// The other installation's lock file, saying `state` of track `track`'s Lane.
fn plant(rig: &TestDir, track: u64, state: State) {
    let entry = Entry {
        generation: 1,
        state,
    };
    let file = LockFile {
        host: "studio-pc".into(),
        pieces: [(lane_file(track), entry)].into(),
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
        plant(rig, app.tracks[held(&lanes)].id, State::Held);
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
        let rows: [Row; 8] = [
            ("cut the selection", synth, true, |app, l| {
                app.clip_selection
                    .single(clip_on(app, l.synth, ClipKind::Midi));
                app.cut_selected_clips();
            }),
            ("paste", synth, true, |app, l| {
                app.clip_selection
                    .single(clip_on(app, l.synth, ClipKind::Midi));
                app.copy_selected_clips();
                app.select_track(l.synth);
                app.playhead_beats = 4.0;
                app.paste_clips_at_playhead();
            }),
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

/// What each row does: its name and the edit.
type SongRow = (&'static str, fn(&mut SlimphonicApp));

#[test]
fn the_song_another_holds_refuses_its_edits() {
    crate::settings::with_temp_config_home(|| {
        let rows: [SongRow; 14] = [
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
            ("the start-tempo drag", |app| {
                let (bpm, released) = (90.0, true);
                app.apply_start_tempo_drag(Some(StartTempoDrag { bpm, released }));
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
            ("colouring a section", |app| {
                app.set_section_color(app.sections.list[0].id, Some(egui::Color32::RED))
            }),
            ("moving a section", |app| {
                let mut wanted = app.sections.list[0].placement;
                wanted.start_beat = 8.0;
                app.set_section_placement(app.sections.list[0].id, wanted, None);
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
            ("a tempo clip trimmed", |app| {
                let inst = &app.tempo_row.instances[0];
                let (id, kind) = (inst.id, InstanceDragKind::ResizeRight);
                let state = InstanceDragState::of_placement(id, &inst.placement, kind, 2.0);
                let (grid, snap, first_frame) = (app.snap_grid(), false, false);
                let trim = LaneAction::Trim {
                    owner: LaneOwner::TempoRow,
                    state,
                    delta_beats: 1.0,
                    grid,
                    snap,
                    first_frame,
                };
                app.apply_tempo_row_output(row_output(vec![trim], None), false);
            }),
            ("a tempo point edited", |app| {
                let clip = &app.automation_library[0];
                let (clip_id, point_id) = (clip.id, clip.points[0].id);
                let edit = AutomationPointEdit::SetValue {
                    clip_id,
                    point_id,
                    value: 37.0,
                };
                app.apply_tempo_row_output(row_output(vec![LaneAction::Point(edit)], None), false);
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
fn a_held_song_greys_the_tempo_field_the_meter_and_swing_but_not_the_loop_range() {
    crate::settings::with_temp_config_home(|| {
        let none = egui::Modifiers::NONE;
        let ctx = crate::fonts::context();
        ctx.global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
        let frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            run_frame(&ctx, input, |ui| app.draw_top_bar(ui))
        };
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: none,
        };
        for held in [false, true] {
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
            // The swing knob sits right of the meter dropdown.
            let swing = meter.center() + egui::vec2(54.0, 0.0);
            let (tempo, amount) = (app.tempo_bpm, app.swing.amount);
            for at in [field.center(), swing] {
                frame(
                    &mut app,
                    vec![egui::Event::PointerMoved(at), press(at, true)],
                );
                let to = at - egui::vec2(0.0, 30.0) + egui::vec2(30.0, 0.0);
                frame(&mut app, vec![egui::Event::PointerMoved(to)]);
                frame(&mut app, vec![press(to, false)]);
                frame(&mut app, Vec::new());
            }
            let changed = (app.tempo_bpm != tempo, app.swing.amount != amount);
            assert_eq!(
                changed,
                (!held, !held),
                "the tempo field and swing, held: {held}"
            );

            // The meter's list opens on a click unless greyed; the hover says why.
            frame(&mut app, vec![egui::Event::PointerMoved(meter.center())]);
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
        plant(&dir, ids.synth, State::Held);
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
        plant(&dir, ids.synth, State::Free);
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
        plant(&dir, ids.synth, State::Held);
        app.ui_time += presence::POLL_SECS;
        app.presence_frame();
        assert_eq!(app.edit_refusal(lane), None, "an empty table never polls");
        app.save.locks.others.insert(lane, "studio-pc".into());
        app.leave_presence();
        assert!(app.save.locks.others.is_empty());
    });
}
