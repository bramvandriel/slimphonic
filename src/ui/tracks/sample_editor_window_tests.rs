use super::central_panel_smoke_tests::{click, flat_shapes, place_closed_clip, placement_centres};
use super::sample_editor_window::stretch_readout;
use super::*;
use crate::clip_mix::ClipStretch;
use crate::clip_placement::PlacementLength;
use crate::lane_owner::LaneOwner;
use crate::ui::panel_probe::find_text;
use crate::InstrumentKind;
use test_tmp::TestDir;

/// A synth track with a placed clip and, last in the undo history, a one-second sample on a
/// Sample track, no audio engine; the sample's folder and the sample clip's instance id.
fn app_with_clip() -> (TestDir, SlimphonicApp, u64) {
    let dir = TestDir::new("sample_editor");
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.add_track(InstrumentKind::TriadicSynth);
    place_closed_clip(&mut app, 0);
    app.add_track(InstrumentKind::Sample);
    let path = dir.join("hit.wav");
    wav_writer::write_wav_f32(&path, 1, 44100, &[0.5; 44100]).unwrap();
    app.create_sample_instance(1, &path, 1.0);
    app.sample_library[0].overview = Some(crate::waveform_overview::WaveformOverview {
        channels: 1,
        buckets_per_second: 100.0,
        buckets: vec![[-0.5, 0.5, -0.5, 0.5]; 100],
    });
    let id = app.tracks[1].sample_instances[0].id;
    (dir, app, id)
}

/// What one frame of the editor's window paints.
fn window_shapes(app: &mut SlimphonicApp) -> Vec<egui::epaint::ClippedShape> {
    let ctx = crate::fonts::context();
    crate::headless_frame::draw_viewports_in_the_frame(&ctx);
    let draw = |ui: &mut egui::Ui| app.draw_sample_editor_window(ui.ctx());
    crate::headless_frame::run_frame(&ctx, Default::default(), draw).shapes
}

/// The rects filled with `color`, left to right.
fn fills(shapes: &[egui::epaint::ClippedShape], color: egui::Color32) -> Vec<egui::Rect> {
    let rect = |s: &egui::Shape| match s {
        egui::Shape::Rect(r) if r.fill == color => Some(r.rect),
        _ => None,
    };
    flat_shapes(shapes).iter().filter_map(rect).collect()
}

fn double_click_the_sample(app: &mut SlimphonicApp) {
    let ctx = crate::fonts::context();
    let at = placement_centres(app, &ctx)[1];
    click(app, &ctx, at);
    click(app, &ctx, at);
}

fn pick_open_in_its_menu(app: &mut SlimphonicApp) {
    let ctx = crate::fonts::context();
    app.dialogs.clip_menu = Some(ClipMenu {
        owner: LaneOwner::Track(1),
        kind: ClipKind::Sample,
        instance_id: app.tracks[1].sample_instances[0].id,
        clip: ClipRef::Sample(app.sample_library[0].id),
        pos: egui::pos2(400.0, 300.0),
        rect: egui::Rect::NOTHING,
    });
    placement_centres(app, &ctx);
    let menu = ctx.memory(|m| m.area_rect(egui::Id::new("placed_clip_menu")));
    // Open is the first entry.
    click(app, &ctx, menu.unwrap().left_top() + egui::vec2(14.0, 14.0));
}

#[test]
fn a_double_click_and_open_in_the_menu_open_the_sample_editor_and_close_the_piano_roll() {
    let (click, menu): (fn(&mut _), fn(&mut _)) = (double_click_the_sample, pick_open_in_its_menu);
    // A lane another installation holds refuses, and leaves the piano roll open.
    for (open, held) in [(click, false), (menu, false), (menu, true)] {
        let (_dir, mut app, id) = app_with_clip();
        let roll = EditorWindow::PianoRoll(app.midi_library[0].id);
        app.open_editor(roll);
        assert_eq!(app.open_editor_windows(), [roll]);
        if held {
            let lane = crate::project::pieces::PieceName::Lane(app.tracks[1].id);
            app.save.locks.others.insert(lane, "studio-pc".into());
        }
        open(&mut app);
        let expected = if held { roll } else { EditorWindow::Sample(id) };
        assert_eq!(app.open_editor_windows(), [expected]);
    }
}

#[test]
fn removing_the_clip_undoing_its_creation_and_freezing_close_the_sample_editor_and_open_none() {
    let remove: fn(&mut SlimphonicApp, u64) =
        |app, id| app.remove_clip_instance(&LaneOwner::Track(1), ClipKind::Sample, id);
    let undo: fn(&mut SlimphonicApp, u64) = |app, _| app.undo();
    let freeze: fn(&mut SlimphonicApp, u64) =
        |app, _| app.tracks[1].frozen = Some(crate::Frozen::stub());
    for (name, gone) in [("remove", remove), ("undo", undo), ("freeze", freeze)] {
        let (_dir, mut app, id) = app_with_clip();
        app.open_editor(EditorWindow::Sample(id));
        assert_eq!(app.open_editor_windows(), [EditorWindow::Sample(id)]);
        gone(&mut app, id);
        window_shapes(&mut app);
        assert!(app.dialogs.sample_editor.is_none(), "{name} closes it");
        app.open_editor(EditorWindow::Sample(id));
        assert!(app.dialogs.sample_editor.is_none(), "{name}: none opens");
    }
}

#[test]
fn without_an_engine_it_lights_what_the_trimmed_clip_plays_and_a_missing_file_is_only_a_line() {
    let (dir, mut app, id) = app_with_clip();
    // At 120 bpm: from 0.25 s to 0.75 s of the one-second sample.
    let clip = &mut app.tracks[1].sample_instances[0];
    (clip.trim_start, clip.length) = (0.5, PlacementLength::Pinned(1.0));
    app.open_editor(EditorWindow::Sample(id));
    let shapes = window_shapes(&mut app);
    assert!(!fills(&shapes, clip_content_color()).is_empty());
    let dim = crate::ui::sampler_ui::unplayed_dim(&crate::fonts::context().global_style().visuals);
    let dimmed = fills(&shapes, dim);
    let at = |x: f32| (x - dimmed[0].left()) / (dimmed[1].right() - dimmed[0].left());
    let lit = [at(dimmed[0].right()), at(dimmed[1].left())];
    assert!((lit[0] - 0.25).abs() < 0.002 && (lit[1] - 0.75).abs() < 0.002);

    std::fs::remove_file(dir.join("hit.wav")).unwrap();
    app.open_editor(EditorWindow::Sample(id));
    let shapes = window_shapes(&mut app);
    assert!(fills(&shapes, clip_content_color()).is_empty());
    assert!(find_text(&shapes, "The file is missing: hit.wav").is_some());
}

#[test]
fn the_view_places_the_clip_in_its_source_as_it_plays() {
    type Set = fn(&mut SlimphonicApp);
    let trimmed: Set = |_| {};
    let reversed: Set = |app| app.tracks[1].sample_instances[0].reversed = true;
    let stretched: Set = |app| app.tracks[1].sample_instances[0].stretch = ClipStretch::Ratio(2.0);
    let playing: Set = |app| (app.playing, app.playhead_beats) = (true, 1.25);
    // The length, the playhead, the mirrored length, the file's seconds in one of the window's.
    for (set, total, playhead, mirrored, file_secs) in [
        (trimmed, 1.0, None, None, 1.0),
        (reversed, 1.0, None, Some(1.0), 1.0),
        (stretched, 2.0, None, None, 0.5),
        (playing, 1.0, Some(0.375), None, 1.0),
    ] {
        let (_dir, mut app, id) = app_with_clip();
        let clip = &mut app.tracks[1].sample_instances[0];
        (clip.trim_start, clip.length) = (0.5, PlacementLength::Pinned(0.5));
        set(&mut app);
        let editor = app.sample_editor_for(id).unwrap();
        let view = app.sample_editor_view(&editor).unwrap();
        let clip = view.clip.unwrap();
        let place = (view.total_secs, clip.start_beat, clip.end_beat);
        assert_eq!(place, (total, 0.25, 0.5));
        let drawn = (view.playhead_secs, view.mirrored_in, view.file_secs_per_sec);
        assert_eq!(drawn, (playhead, mirrored, file_secs));
    }
}

#[test]
fn the_readout_says_what_was_done_to_the_clips_time() {
    for (stretch, sample, text) in [
        (ClipStretch::Off, Some(92.0), "Not stretched"),
        (ClipStretch::Ratio(1.003), None, "Not stretched"),
        (ClipStretch::Ratio(1.12), None, "Stretched to 112 %"),
        (ClipStretch::ToTempo, Some(92.0), "92 bpm played at 120 bpm"),
    ] {
        assert_eq!(stretch_readout(stretch, sample, 120.0), text);
    }
}
