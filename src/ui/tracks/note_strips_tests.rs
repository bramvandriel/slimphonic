//! Test-only: the names under a lane's sample clips through real frames: where each stands on a
//! stretched, trimmed and reversed clip, two clips' overlap after their tunes, a frozen row.

use super::central_panel_smoke_tests::{flat_shapes, layout_at, view_of};
use super::*;
use crate::clip_mix::{tuned, ClipStretch};
use crate::clip_placement::PlacementLength;
use crate::{InstrumentKind, SampleClipInstance};
use pitch_detect::{Area, Kind, Reading};
use test_tmp::TestDir;

const E4: Reading = Reading::Note(64);
const A3: Reading = Reading::Note(57);
const C_MAJOR: Reading = Reading::Chord {
    root: 0,
    kind: Kind::Major,
    bass: None,
};

/// An Expanded Samples row at 120 BPM with a 4 s clip (8 beats) at each of `starts`, its file
/// read as `areas` (seconds).
fn song(starts: &[f32], areas: &[(f64, f64, Reading)]) -> (SlimphonicApp, TestDir) {
    let dir = TestDir::new("note_strips");
    let path = dir.join("sample.wav");
    wav_writer::write_wav_f32(&path, 1, 8000, &[0.1; 32_000]).unwrap();
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let row = app.add_track(InstrumentKind::Sample);
    for start in starts {
        app.create_sample_instance(row, &path, *start);
    }
    let area = |(from, to, reading): &(f64, f64, Reading)| Area {
        from: *from,
        to: *to,
        reading: reading.clone(),
        certainty: 1.0,
    };
    let areas: Vec<Area> = areas.iter().map(area).collect();
    let path = app.sample_library[0].path.clone();
    app.sample_files.analyses.set(&path, &areas);
    app.selection = crate::Selection::None;
    app.tracks[row].height.state = crate::track_layout::HeightState::Expanded;
    app.refresh_track_layout();
    (app, dir)
}

/// What a frame paints, the row and the names in its strip, each with the beat it starts at.
fn drawn(app: &mut SlimphonicApp) -> (Vec<egui::Shape>, egui::Rect, Vec<(String, f32)>) {
    let ctx = crate::fonts::context();
    let (row, lane) = layout_at(app, &ctx, 1200.0).rows[0];
    let shapes = painted(app, &ctx);
    let band = lane.bottom()..=lane.bottom() + crate::ui::widgets::NOTE_STRIP_HEIGHT;
    let mut names: Vec<_> = (shapes.iter())
        .filter_map(|shape| match shape {
            egui::Shape::Text(t) if band.contains(&t.pos.y) && t.pos.x > lane.left() => {
                let beat = view_of(app).x_to_beat(lane, t.pos.x - 3.0);
                Some((t.galley.text().to_owned(), (beat * 10.0).round() / 10.0))
            }
            _ => None,
        })
        .collect();
    names.sort_by(|a, b| a.1.total_cmp(&b.1));
    (shapes, row, names)
}

/// The shapes of one frame of the pane, in paint order.
fn painted(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<egui::Shape> {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_central_panel(ui));
    flat_shapes(&out.shapes)
}

/// Each playhead line painted: its place in paint order and its two ends' heights.
fn playheads(shapes: &[egui::Shape]) -> Vec<(usize, [f32; 2])> {
    let colour = theme::palette().playhead;
    (shapes.iter().enumerate())
        .filter_map(|(i, shape)| match shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.color == colour && stroke.width == 2.0 =>
            {
                Some((i, [points[0].y, points[1].y]))
            }
            _ => None,
        })
        .collect()
}

/// The names' frames, by their fill.
fn is_frame(app: &SlimphonicApp) -> impl Fn(&egui::Shape) -> bool {
    let fill = theme::daw_visuals().extreme_bg_color;
    let fill = fill.blend(lane_draw::dark(track_color(&app.tracks[0])));
    move |s| matches!(s, egui::Shape::Rect(r) if r.fill == fill)
}

fn frames(app: &SlimphonicApp, shapes: &[egui::Shape]) -> usize {
    let is_frame = is_frame(app);
    shapes.iter().filter(|s| is_frame(s)).count()
}

#[test]
fn a_lanes_names_stand_on_an_opaque_frame_and_the_sample_editors_do_not() {
    let (mut app, _dir) = song(&[0.0], &[(0.0, 4.0, A3)]);
    let colour = track_color(&app.tracks[0]);
    app.playhead_beats = 2.0;
    let (shapes, row, _) = drawn(&mut app);
    let frame = shapes.iter().position(is_frame(&app)).expect("the frame");
    let egui::Shape::Rect(shape) = &shapes[frame] else {
        unreachable!()
    };
    assert!(shape.fill.is_opaque());
    assert_eq!(shape.stroke.color, colour);
    let near_white = theme::palette().clip_text;
    let is_name = |s: &egui::Shape| matches!(s, egui::Shape::Text(t) if t.galley.text() == "A3" && t.galley.job.sections[0].format.color == near_white);
    assert!(shapes.iter().any(is_name), "in near-white");
    // The one playhead is over the frame and its name, ruler to list floor.
    let last_name = shapes.iter().rposition(is_name).unwrap();
    let playheads = playheads(&shapes);
    let [(at, [top, bottom])] = playheads[..] else {
        panic!("one playhead: {playheads:?}");
    };
    assert!(at > frame && at > last_name, "over the names");
    assert!(top < row.top() && bottom > row.bottom(), "{top}..{bottom}");

    // A menu is above it.
    let menu = crate::ui::tracks::ClipMenu {
        owner: crate::lane_owner::LaneOwner::Track(0),
        instance_id: app.tracks[0].sample_instances[0].id,
        kind: crate::ClipKind::Sample,
        clip: crate::ClipRef::Sample(app.sample_library[0].id),
        pos: egui::pos2(600.0, 100.0),
        rect: egui::Rect::NOTHING,
    };
    app.dialogs.clip_menu = Some(menu);
    // A new menu's first frame only sizes it.
    let ctx = crate::fonts::context();
    painted(&mut app, &ctx);
    let shapes = painted(&mut app, &ctx);
    let entry = |s: &egui::Shape| matches!(s, egui::Shape::Text(t) if t.galley.text() == "Open");
    let entry = shapes.iter().position(entry).expect("the menu's Open");
    assert!(entry > self::playheads(&shapes)[0].0, "the menu is above");
    app.dialogs.clip_menu = None;

    let id = app.tracks[0].sample_instances[0].id;
    let editor = app.sample_editor_for(id).unwrap();
    let strip = app.sample_editor_view(&editor).unwrap().note_strip;
    assert_eq!(strip.fill, egui::Color32::TRANSPARENT);
}

#[test]
fn each_name_stands_where_the_clip_plays_its_area() {
    let areas = [
        (0.0, 1.0, A3),
        (1.0, 1.6, Reading::Unclear),
        // Too narrow for its name.
        (1.6, 1.7, E4),
        (2.0, 4.0, C_MAJOR),
    ];
    type Case = (
        &'static str,
        fn(&mut SampleClipInstance),
        [(&'static str, f32); 3],
    );
    let cases: [Case; 4] = [
        ("plain", |_| {}, [("A3", 4.0), ("?", 6.0), ("C", 8.0)]),
        (
            "trimmed",
            |c| (c.placement.trim_start, c.placement.length) = (1.0, PlacementLength::Pinned(7.0)),
            [("A3", 4.0), ("?", 5.0), ("C", 7.0)],
        ),
        (
            "stretched",
            |c| {
                c.stretch = ClipStretch::Ratio(2.0);
                c.placement.length = PlacementLength::Pinned(16.0);
            },
            [("A3", 4.0), ("?", 8.0), ("C", 12.0)],
        ),
        (
            "reversed",
            |c| c.reversed = true,
            [("C", 4.0), ("?", 8.8), ("A3", 10.0)],
        ),
    ];
    for (case, edit, expected) in cases {
        let (mut app, _dir) = song(&[4.0], &areas);
        edit(&mut app.tracks[0].sample_instances[0]);
        let (shapes, _, names) = drawn(&mut app);
        assert_eq!(names, expected.map(|(n, b)| (n.to_owned(), b)), "{case}");
        assert_eq!(frames(&app, &shapes), 1, "{case}");
    }
}

#[test]
fn a_name_in_the_scale_is_spelt_as_in_the_piano_roll_under_either_note_names_setting() {
    use crate::computer_keyboard::{KeyboardScale, NoteSpelling};
    use crate::midi_clip::{note_name_in_key, pitch_class_name_in_key};
    let (kind, bass) = (Kind::Major, None);
    let chord = Reading::Chord {
        root: 10,
        kind,
        bass,
    };
    let (mut app, _dir) = song(&[0.0], &[(0.0, 2.0, Reading::Note(58)), (2.0, 4.0, chord)]);
    app.key = (5, KeyboardScale::Major);
    let editor = app.sample_editor_for(app.tracks[0].sample_instances[0].id);
    for (spelling, expected) in [
        (NoteSpelling::Plain, ["A#3", "A#"]),
        (NoteSpelling::ByKey, ["Bb3", "Bb"]),
    ] {
        app.computer_keys.spelling = spelling;
        let key = app.keyboard_layout().note_key();
        let roll = [note_name_in_key(58, key), pitch_class_name_in_key(58, key)];
        assert_eq!(roll, expected);
        let lane = drawn(&mut app).2.into_iter().map(|(name, _)| name);
        assert_eq!(lane.collect::<Vec<_>>(), expected, "{spelling:?}");
        let view = app.sample_editor_view(editor.as_ref().unwrap()).unwrap();
        let names = view.note_strip.names.into_iter().map(|area| area.name);
        assert_eq!(names.collect::<Vec<_>>(), expected, "{spelling:?}");
    }
}

/// Both clips, the lower first, play the file as if from beat 4 up to beat 12.
#[test]
fn an_overlap_is_named_once_when_both_clips_read_the_same_and_left_empty_otherwise() {
    let areas = [(0.0, 2.0, E4), (2.0, 4.0, A3)];
    let up = 300;
    for (bpm, starts, tunes, expected) in [
        (120.0, [4.0, 8.0], [up, up], &[("G4", 4.0), ("C4", 8.0)][..]),
        (120.0, [4.0, 8.0], [0, up], &[("E4", 4.0)][..]),
        // Covered whole: only the upper clip counts, also where the ends round apart.
        (120.0, [4.0, 4.0], [0, up], &[("G4", 4.0), ("C4", 8.0)][..]),
        (150.0, [8.0, 4.5], [0, up], &[("G4", 4.5), ("C4", 9.0)][..]),
    ] {
        let (mut app, _dir) = song(&starts, &areas);
        app.tempo_bpm = bpm;
        let clips = &mut app.tracks[0].sample_instances;
        for (clip, tune) in clips.iter_mut().zip(tunes) {
            clip.placement.trim_start = clip.start_beat - 4.0;
            clip.placement.length = PlacementLength::Pinned(12.0 - clip.start_beat);
            clip.edits = tuned(tune, true, false);
        }
        let (_, _, names) = drawn(&mut app);
        let names: Vec<_> = names.iter().map(|(n, b)| (n.as_str(), *b)).collect();
        assert_eq!(names, expected, "{bpm} {starts:?} {tunes:?}");
    }
}

#[test]
fn a_frozen_rows_veil_greys_the_names_with_the_clips() {
    let (mut app, _dir) = song(&[4.0], &[(0.0, 4.0, A3)]);
    app.tracks[0].frozen = Some(crate::Frozen::stub());
    let (shapes, row, _) = drawn(&mut app);
    let is_name = |s: &egui::Shape| matches!(s, egui::Shape::Text(t) if t.galley.text() == "A3");
    let name = shapes.iter().position(is_name).expect("the name");
    let visuals = theme::daw_visuals();
    let veil = crate::ui::widgets::inactive_look(&visuals)
        .pill
        .gamma_multiply(0.6);
    let over_strip = |s: &egui::Shape| matches!(s, egui::Shape::Rect(r) if r.fill == veil && r.rect.bottom() >= row.bottom() - 1.0);
    assert!(shapes[name..].iter().any(over_strip));
}
