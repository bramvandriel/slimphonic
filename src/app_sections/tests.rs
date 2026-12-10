use super::*;
use crate::app_clips::SelectedClipInstance;
use crate::clip_placement::PlacementLength;
use crate::project::{PlacementData, SectionData};
use crate::ClipKind;
use test_tmp::TestDir;

fn app_with(starts: &[f32]) -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    for &beat in starts {
        app.add_section_at(beat).expect("room for a section");
    }
    app
}

/// Name, start and end of every section.
fn spans(app: &SlimphonicApp) -> Vec<(String, f32, f32)> {
    let list = &app.sections.list;
    list.iter()
        .map(|s| (s.name.clone(), s.start(), s.end()))
        .collect()
}

fn saved_and_opened(app: &mut SlimphonicApp, dir: &TestDir) -> SlimphonicApp {
    app.save_project_as(dir.to_path_buf()).expect("save");
    let mut opened = SlimphonicApp::for_test();
    opened.open_project(dir.to_path_buf()).expect("open");
    opened
}

#[test]
fn every_action_is_one_undo_step_that_undo_and_redo_walk() {
    let mut app = SlimphonicApp::for_test();
    let red = Some(Color32::RED);
    let mut states = vec![spans(&app)];
    let mut push = |app: &SlimphonicApp| states.push(spans(app));
    let first = app.add_section_at(0.0).expect("create");
    push(&app);
    let second = app.add_section_at(64.0).expect("a second one");
    push(&app);
    app.rename_section(first, "Intro".into());
    push(&app);
    let moved = Placement {
        start_beat: 8.0,
        ..app.sections.list[0].placement
    };
    app.set_section_placement(first, moved, None);
    push(&app);
    app.set_section_color(first, red);
    push(&app);
    app.remove_section(second);
    push(&app);
    assert_eq!(app.undo.undo_stack.len(), 6, "one step per action");
    assert_eq!(states[1][0].0, "Section 1");
    assert_eq!(states[2][1].0, "Section 2", "named after the count");

    for expected in states.iter().rev().skip(1) {
        app.undo();
        assert_eq!(&spans(&app), expected);
    }
    for expected in &states[1..] {
        app.redo();
        assert_eq!(&spans(&app), expected);
    }
    assert_eq!(
        app.sections.list[0].color, red,
        "the colour came back with redo"
    );
}

#[test]
fn an_edit_that_changes_nothing_leaves_no_step() {
    let mut app = app_with(&[0.0]);
    let id = app.sections.list[0].id;
    let before = app.undo.undo_stack.len();
    app.rename_section(id, "Section 1".into());
    app.set_section_color(id, None);
    app.set_section_placement(id, app.sections.list[0].placement, None);
    app.remove_section(id + 100);
    assert_eq!(app.undo.undo_stack.len(), before);
}

#[test]
fn a_restore_drops_a_selection_whose_section_is_gone() {
    let mut app = app_with(&[0.0]);
    app.add_section_at(64.0);
    let second = app.sections.selected.expect("the new one is selected");
    app.undo();
    assert_eq!(app.sections.selected, None);
    app.redo();
    app.select_section(Some(second));
    assert_eq!(app.sections.selected, Some(second));
}

#[test]
fn selecting_a_section_clears_the_clip_selection() {
    let mut app = app_with(&[0.0]);
    let clip = SelectedClipInstance::on_track(1, ClipKind::Midi, 7);
    app.clip_selection.toggle(clip);
    app.select_section(None);
    assert!(
        app.clip_selection.contains(&clip),
        "deselecting leaves clips"
    );
    app.select_section(Some(app.sections.list[0].id));
    assert!(app.clip_selection.is_empty());
}

#[test]
fn save_and_reopen_keeps_name_span_colour_and_the_lane_flag_and_new_clears_them() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("slimphonic_sections_round_trip");
        let mut app = app_with(&[24.0, 4.0]);
        let first = app.sections.list[0].id;
        app.rename_section(first, "Verse".into());
        app.set_section_color(first, Some(Color32::from_rgb(0x12, 0xab, 0xef)));
        app.sections.shown = true;
        let mut opened = saved_and_opened(&mut app, &dir);
        assert_eq!(spans(&opened), spans(&app));
        assert_eq!(opened.sections.list[0].color, app.sections.list[0].color);
        assert_eq!(opened.sections.list[1].color, None);
        assert_eq!(
            opened.sections.list[0].placement.length,
            PlacementLength::Pinned(20.0)
        );
        assert!(opened.sections.shown);
        opened.reset_to_blank_project();
        assert!(opened.sections.list.is_empty() && !opened.sections.shown);
        assert_eq!(opened.sections.selected, None);
    });
}

#[test]
fn bad_sections_are_dropped_with_one_warning_and_of_two_overlapping_the_earlier_stays() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("slimphonic_sections_bad_data");
        let mut app = SlimphonicApp::for_test();
        app.save_project_as(dir.to_path_buf()).expect("save");
        let song = dir.path().join(crate::project::pieces::SONG_FILE);
        crate::project::edit_piece(&song, |song: &mut crate::project::pieces::Song| {
            let section = |start_beat: f32, length: f32| SectionData {
                placement: PlacementData {
                    start_beat,
                    trim_start: 0.0,
                    length: Some(length),
                },
                name: "S".into(),
                color: None,
            };
            // Good, a negative start, an overlap of the first, a zero length, good.
            song.sections = vec![
                section(0.0, 32.0),
                section(-5.0, 8.0),
                section(16.0, 8.0),
                section(60.0, 0.0),
                section(80.0, 32.0),
            ];
        });
        let mut opened = SlimphonicApp::for_test();
        opened.open_project(dir.to_path_buf()).expect("open");
        let kept: Vec<_> = spans(&opened).into_iter().map(|(_, s, e)| (s, e)).collect();
        assert_eq!(kept, [(0.0, 32.0), (80.0, 112.0)]);
        let status = opened.status.text().unwrap_or_default().to_string();
        assert_eq!(status.matches("section(s)").count(), 1, "{status}");
    });
}
