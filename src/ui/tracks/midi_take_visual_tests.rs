use super::*;
use crate::midi_take::MidiTake;
use crate::InstrumentKind;

fn app_with_instrument() -> (SlimphonicApp, usize) {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::Sampler);
    app.select_track(idx);
    (app, idx)
}

#[test]
fn pulse_shows_for_a_track_that_will_record_midi_stopped_or_playing() {
    let (mut app, idx) = app_with_instrument();
    let id = app.tracks[idx].id;
    let other = app.add_track(InstrumentKind::Sampler);
    app.select_track(idx);
    let other_id = app.tracks[other].id;
    assert!(app.will_record_midi_lanes().is_empty(), "Record is off");
    app.recording = true;
    for playing in [false, true] {
        app.playing = playing;
        let lanes = app.will_record_midi_lanes();
        assert!(lanes.contains(&id));
        assert!(!lanes.contains(&other_id), "an unfocused track stays still");
    }
    app.takes
        .midi_takes
        .insert(id, MidiTake::start(id, 0.0, 0.0, std::iter::empty()));
    assert!(!app.will_record_midi_lanes().contains(&id), "a take runs");
    app.takes.midi_takes.clear();
    app.recording = false;
    app.takes.midi_record_now.insert(other_id);
    let lanes = app.will_record_midi_lanes();
    assert!(lanes.contains(&other_id) && !lanes.contains(&id));
}

#[test]
fn growing_box_is_drawn_for_a_midi_take() {
    let view = TimelineView::new(16.0, 0.0, 4.0);
    let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 40.0));
    let mut take = MidiTake::start(1, 8.0, 8.0, std::iter::empty());
    let end = row::midi_take_end_beat(&take, 11.0);
    let rect = row::take_box_rect(view, lane, take.start_bar_beat, end);
    assert!((rect.left() - view.beat_to_x(lane, 8.0)).abs() < 1e-3);
    assert!((rect.right() - view.beat_to_x(lane, 11.0)).abs() < 1e-3);
    take.wrapped = true;
    take.range = Some((8.0, 12.0));
    assert_eq!(row::midi_take_end_beat(&take, 9.0), 12.0);
}

#[test]
fn note_silhouette_is_shared_by_clip_and_take() {
    let view = TimelineView::new(16.0, 0.0, 4.0);
    let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 40.0));
    let note = |n, s| crate::audio::PlacedMidiNote {
        note: n,
        start_beat: s,
        length_beats: 1.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    };
    let notes = [note(60, 0.0), note(72, 1.0)];
    let rects = note_silhouette_rects(view, lane, lane, &notes, (60, 72));
    assert_eq!(rects.len(), 2);
    assert!(
        rects[1].center().y < rects[0].center().y,
        "higher pitch sits higher"
    );
    assert!(note_silhouette_rects(view, lane, lane, &[], (60, 72)).is_empty());
}

#[test]
fn a_notes_silhouette_y_is_the_same_for_the_full_clip_and_a_trimmed_window() {
    let view = TimelineView::new(16.0, 0.0, 4.0);
    let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 40.0));
    let note = |n, s| crate::audio::PlacedMidiNote {
        note: n,
        start_beat: s,
        length_beats: 1.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    };
    let range = (48, 72);
    let full = note_silhouette_rects(view, lane, lane, &[note(48, 0.0), note(72, 1.0)], range);
    let top_half = note_silhouette_rects(view, lane, lane, &[note(72, 1.0)], range);
    assert_eq!(top_half.len(), 1);
    assert_eq!(top_half[0].center().y, full[1].center().y);
}

#[test]
fn a_clip_spanning_three_semitones_draws_in_the_lower_quarter_of_the_silhouette() {
    let mut clip = crate::midi_clip::MidiClip::new(1, "Test".to_string());
    for (i, n) in [60u8, 62, 63].into_iter().enumerate() {
        clip.notes.push(crate::midi_clip::MidiNote {
            id: i as u64 + 1,
            note: n,
            start_beat: i as f32,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
    }
    let range = library_silhouette_range(&clip).unwrap();
    assert_eq!(range, (60, 72));
    let view = TimelineView::new(16.0, 0.0, 4.0);
    let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 40.0));
    let notes: Vec<_> = clip
        .notes
        .iter()
        .map(|n| crate::audio::PlacedMidiNote {
            note: n.note,
            start_beat: n.start_beat,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        })
        .collect();
    let rects = note_silhouette_rects(view, lane, lane, &notes, range);
    // The drawable band is the lane less 3 px of padding top and bottom.
    let quarter_line = lane.bottom() - 3.0 - (lane.height() - 6.0) / 4.0;
    assert!(rects.iter().all(|r| r.center().y >= quarter_line - 0.01));
}

#[test]
fn a_clip_whose_panel_changes_its_notes_wears_the_performed_mark_and_a_neutral_one_does_not() {
    let clip_rect = egui::Rect::from_min_size(egui::pos2(100.0, 20.0), egui::vec2(80.0, 30.0));
    let mut clip = crate::midi_clip::MidiClip::new(1, "C".to_string());
    assert_eq!(super::lane_draw::performed_mark(clip_rect, &clip), None);
    clip.performance.enabled = true;
    assert_eq!(
        super::lane_draw::performed_mark(clip_rect, &clip),
        None,
        "the master switch alone changes nothing"
    );
    clip.performance.velocity.enabled = true;
    let bars = super::lane_draw::performed_mark(clip_rect, &clip).expect("a mark");
    for bar in bars {
        assert!(clip_rect.contains_rect(bar), "{bar:?} inside {clip_rect:?}");
        assert!(bar.left() > clip_rect.center().x, "at the top right");
        assert!(bar.top() < clip_rect.center().y);
    }
    let sliver = egui::Rect::from_min_size(clip_rect.min, egui::vec2(20.0, 30.0));
    assert_eq!(
        super::lane_draw::performed_mark(sliver, &clip),
        None,
        "skipped on slivers"
    );
}
