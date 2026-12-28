use super::central_panel_smoke_tests::{
    click, flat_shapes, place_closed_clip, placement_centres, placement_spans,
};
use super::fade_handles::{bend_tension, dragged_fade_secs, set_manual_secs, FadeSide};
use super::sample_editor_window::{stretch_readout, tune_knobs, MIN_WINDOW_SIZE};
use super::*;
use crate::app_clips::SelectedClipInstance;
use crate::clip_mix::{tuned, ClipEdits, ClipFade, ClipStretch};
use crate::clip_placement::PlacementLength;
use crate::lane_owner::LaneOwner;
use crate::ui::panel_probe::{accent_frame, button_event, find_text, hover_and_click};
use crate::InstrumentKind;
use sample_asset::{NormalizeMode, SampleEdits};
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
    window_frame(app, &crate::fonts::context(), Vec::new())
}

fn window_frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> Vec<egui::epaint::ClippedShape> {
    crate::headless_frame::draw_viewports_in_the_frame(ctx);
    let mut draw = |ui: &mut egui::Ui| app.draw_sample_editor_window(ui.ctx());
    accent_frame(ctx, events, &mut draw).shapes
}

/// Rests the pointer on the pill reading `label`, then clicks it; what the rest painted.
fn click_pill(app: &mut SlimphonicApp, label: &str) -> Vec<egui::epaint::ClippedShape> {
    let ctx = crate::fonts::context();
    ctx.global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
    let at = find_text(&window_frame(app, &ctx, Vec::new()), label);
    let at = at.expect(label).center();
    window_frame(app, &ctx, vec![egui::Event::PointerMoved(at)]);
    let rested = (0..4).map(|_| window_frame(app, &ctx, Vec::new())).last();
    let mut draw = |ui: &mut egui::Ui| app.draw_sample_editor_window(ui.ctx());
    hover_and_click(&ctx, at, &mut draw);
    rested.unwrap()
}

/// The knob face nearest `label`, beside it or under it.
fn knob_of(shapes: &[egui::epaint::ClippedShape], label: &str) -> egui::Rect {
    let label = find_text(shapes, label).unwrap().center();
    let mut faces = flat_shapes(shapes);
    faces.retain(|s| matches!(s, egui::Shape::Circle(c) if c.fill == egui::Color32::BLACK));
    faces.sort_by_key(|s| s.visual_bounding_rect().center().distance(label) as i32);
    faces[0].visual_bounding_rect()
}

/// Presses the knob of `label` and drags it to each of `ups`, in points above the press.
fn drag_knob(app: &mut SlimphonicApp, label: &str, ups: &[f32]) {
    let knob = knob_of(&window_shapes(app), label).center();
    let to: Vec<_> = ups.iter().map(|&up| knob - egui::vec2(0.0, up)).collect();
    drag(app, knob, &to);
}

/// Presses at `from`, drags through `to` and lets go.
fn drag(app: &mut SlimphonicApp, from: egui::Pos2, to: &[egui::Pos2]) {
    let ctx = crate::fonts::context();
    window_frame(app, &ctx, Vec::new());
    let button = |at, down| button_event(at, egui::PointerButton::Primary, down);
    let mut events = vec![egui::Event::PointerMoved(from), button(from, true)];
    events.extend(to.iter().map(|&at| egui::Event::PointerMoved(at)));
    events.push(button(*to.last().unwrap(), false));
    for event in events {
        window_frame(app, &ctx, vec![event]);
    }
}

/// Ctrl+Z in the editor's own window.
fn undo_in_the_window(app: &mut SlimphonicApp) {
    let undo = crate::headless_frame::ctrl_key_input(egui::Key::Z);
    let draw = |ui: &mut egui::Ui| app.draw_sample_editor_window(ui.ctx());
    crate::headless_frame::run_frame(&crate::fonts::context(), undo, draw);
}

/// The open editor's edits as its view shows them, and the mirroring its picture is drawn with.
fn shown_edits(app: &SlimphonicApp) -> (SampleEdits, bool) {
    let editor = app.dialogs.sample_editor.as_ref().unwrap();
    let view = app.sample_editor_view(editor).unwrap();
    (view.edits, view.mirrored_in.is_some())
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
    for (open, held, by_its_clip) in [
        (click, false, true),
        (menu, false, false),
        (menu, true, false),
    ] {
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
        // Only the double-click hands on where the clip is.
        let (left, right, y) = placement_spans(&mut app, &crate::fonts::context())[1];
        let beside = app.window_placements.beside.filter(|(of, clip)| {
            *of == expected
                && clip.x_range() == egui::Rangef::new(left, right)
                && clip.y_range().contains(y)
        });
        assert_eq!(beside.is_some(), by_its_clip);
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
fn lines_mark_full_scale_and_the_played_parts_ends() {
    let (_dir, mut app, id) = app_with_clip();
    let clip = &mut app.tracks[1].sample_instances[0];
    (clip.trim_start, clip.length) = (0.5, PlacementLength::Pinned(0.5));
    clip.gain_db = decibel::gain_to_db(2.0); // its 0.5 to full scale
    app.open_editor(EditorWindow::Sample(id));
    let shapes = window_shapes(&mut app);
    let (mut full, mut ends) = (Vec::new(), Vec::new());
    for shape in flat_shapes(&shapes) {
        if let egui::Shape::LineSegment { points, stroke } = shape {
            if points[0].y == points[1].y {
                full.push(points[0].y);
            } else if stroke.color == theme::palette().selection_stroke {
                ends.push(points[0].x);
            }
        }
    }
    let wave = fills(&shapes, clip_content_color())[0];
    assert!((full[0] - wave.top()).abs() < 0.01 && (full[1] - wave.bottom()).abs() < 0.01);
    let dim = crate::ui::sampler_ui::unplayed_dim(&crate::fonts::context().global_style().visuals);
    let dimmed = fills(&shapes, dim);
    assert_eq!(ends, [dimmed[0].right(), dimmed[1].left()]);

    // Untrimmed and scrolled to its end, where the scroll's rounding puts the end past the plot.
    let clip = &mut app.tracks[1].sample_instances[0];
    (clip.trim_start, clip.length) = (0.0, PlacementLength::Pinned(2.0));
    let display = &mut app.dialogs.sample_editor.as_mut().unwrap().display;
    (display.visible_secs, display.scroll_secs) = (0.22, 1.0 - 0.22);
    let mut lines = flat_shapes(&window_shapes(&mut app));
    let edge = theme::palette().selection_stroke;
    lines.retain(|s| matches!(s, egui::Shape::LineSegment { stroke, .. } if stroke.color == edge));
    assert_eq!(lines.len(), 1);
}

#[test]
fn the_fades_handles_stand_on_their_curves_and_a_drag_of_one_is_one_undo_step() {
    let fades = |app: &SlimphonicApp| {
        let clip = &app.tracks[1].sample_instances[0];
        [clip.fade_in, clip.fade_out]
    };
    // Of the handles, each fade's length and curve, the one dragged by `x`, `y`.
    for (reversed, ratio, handle, x, y) in [
        (false, 1.0, 0, 600.0, 0.0),
        (true, 2.0, 2, -600.0, 0.0),
        (false, 2.0, 1, 0.0, -40.0),
    ] {
        let (_dir, mut app, id) = app_with_clip();
        let clip = &mut app.tracks[1].sample_instances[0];
        (clip.reversed, clip.stretch) = (reversed, ClipStretch::Ratio(ratio));
        set_manual_secs(&mut clip.fade_in, 0.2);
        set_manual_secs(&mut clip.fade_out, 0.3);
        clip.fade_in.tension = Some(0.2);
        app.open_editor(EditorWindow::Sample(id));
        let (mut dots, mut curves) = (Vec::new(), Vec::new());
        for shape in flat_shapes(&window_shapes(&mut app)) {
            match shape {
                egui::Shape::Circle(c) if c.fill == clip_content_color() => dots.push(c),
                egui::Shape::Path(path) => curves.push(path.points),
                _ => {}
            }
        }
        let on = [curves[0][48], curves[0][24], curves[1][0], curves[1][24]];
        for (dot, on) in dots.iter().zip(on) {
            assert!(dot.center.distance(on) < 0.1 && dot.radius == 1.5 * 1.5); // the lane's: 1.5
        }
        assert_eq!(dots.len(), 4);

        let (before, mut want) = (fades(&app), fades(&app));
        // The untrimmed clip lasts `ratio` seconds, its fades half of one together.
        let gap = f64::from(dots[2].center.x - dots[0].center.x);
        let (len, secs) = (f64::from(ratio), f64::from(x * (ratio - 0.5)) / gap);
        let dragged = |side, was| dragged_fade_secs(side, 0.0, len, was, secs, 60.0);
        match handle {
            0 => set_manual_secs(&mut want[0], dragged(FadeSide::In, 0.2)),
            2 => set_manual_secs(&mut want[1], dragged(FadeSide::Out, 0.3)),
            // The frame that starts the drag, half way, bends nothing.
            _ => bend_tension(&mut want[0], 0.0, y / 2.0),
        }
        let (from, by) = (dots[handle].center, egui::vec2(x, y));
        drag(&mut app, from, &[0.5, 0.75, 1.0].map(|k| from + by * k));
        assert_eq!(format!("{:.3?}", fades(&app)), format!("{want:.3?}"));
        assert!(app.status.text().unwrap().starts_with("Fade-"));
        app.undo();
        assert_eq!(fades(&app), before, "one undo step");
        let press = |down| button_event(from, egui::PointerButton::Secondary, down);
        let ctx = crate::fonts::context();
        for event in [egui::Event::PointerMoved(from), press(true), press(false)] {
            window_frame(&mut app, &ctx, vec![event]);
        }
        let values = |[a, b]: [_; 2]| [a, b].map(|f: ClipFade| [f.manual_secs, f.tension]);
        let mut reset = values(before);
        reset[handle / 2][handle % 2] = None;
        assert_eq!(values(fades(&app)), reset);
    }
}

#[test]
fn the_view_places_the_clip_in_its_source_as_it_plays() {
    type Set = fn(&mut SlimphonicApp);
    let trimmed: Set = |_| {};
    let reversed: Set = |app| app.tracks[1].sample_instances[0].reversed = true;
    let stretched: Set = |app| app.tracks[1].sample_instances[0].stretch = ClipStretch::Ratio(2.0);
    let both: Set = |app| {
        let clip = &mut app.tracks[1].sample_instances[0];
        (clip.reversed, clip.stretch) = (true, ClipStretch::Ratio(2.0));
    };
    let playing: Set = |app| (app.playing, app.playhead_beats) = (true, 1.25);
    let up_300: Set = |app| app.tracks[1].sample_instances[0].edits = tuned(300, true, true);
    // The length, the playhead, the mirrored length, the file's seconds in one of the window's,
    // and where A minor from 0.25 to 0.5 s of the file stands, by which name.
    for (set, total, playhead, mirrored, file_secs, named) in [
        (trimmed, 1.0, None, None, 1.0, (0.25, 0.5, "Am")),
        (reversed, 1.0, None, Some(1.0), 1.0, (0.5, 0.75, "Am")),
        (stretched, 2.0, None, None, 0.5, (0.5, 1.0, "Am")),
        (both, 2.0, None, Some(2.0), 0.5, (1.0, 1.5, "Am")),
        (playing, 1.0, Some(0.375), None, 1.0, (0.25, 0.5, "Am")),
        (up_300, 1.0, None, None, 1.0, (0.25, 0.5, "Cm")),
    ] {
        let (_dir, mut app, id) = app_with_clip();
        let a_minor = pitch_detect::Area {
            from: 0.25,
            to: 0.5,
            reading: pitch_detect::Reading::Chord {
                root: 9,
                kind: pitch_detect::Kind::Minor,
                bass: None,
            },
            certainty: 1.0,
        };
        let analyses = &mut app.sample_files.analyses;
        analyses.set(&app.sample_library[0].path, &[a_minor]);
        let clip = &mut app.tracks[1].sample_instances[0];
        (clip.trim_start, clip.length) = (0.5, PlacementLength::Pinned(0.5));
        set(&mut app);
        let editor = app.sample_editor_for(id).unwrap();
        let view = app.sample_editor_view(&editor).unwrap();
        let area = &view.note_strip.names[0];
        assert_eq!((area.from, area.to, area.name.as_str()), named);
        let clip = view.clip.unwrap();
        let place = (view.total_secs, clip.start_beat, clip.end_beat);
        assert_eq!(place, (total, 0.25, 0.5));
        let drawn = (view.playhead_secs, view.mirrored_in, view.file_secs_per_sec);
        assert_eq!(drawn, (playhead, mirrored, file_secs));
    }
}

#[test]
fn each_pill_changes_its_clip_alone_as_one_undo_step() {
    let plain = SampleEdits::default();
    let set = |f: fn(&mut SampleEdits)| {
        let mut edits = plain;
        f(&mut edits);
        edits
    };
    for (label, edits) in [
        ("Reverse", set(|e| e.reverse = true)),
        ("Swap L/R", set(|e| e.swap_stereo = true)),
        ("Remove DC", set(|e| e.remove_dc_offset = true)),
        (
            "Normalize",
            set(|e| e.normalize = Some(NormalizeMode::Peak)),
        ),
    ] {
        let (dir, mut app, id) = app_with_clip();
        app.create_sample_instance(1, &dir.join("hit.wav"), 8.0);
        app.open_editor(EditorWindow::Sample(id));
        let expect = |app: &SlimphonicApp, edits: SampleEdits, when: &str| {
            // What the lane draws and the engine plays both clips with.
            let of = |c: &SampleClipInstance| SampleEdits {
                reverse: c.reversed,
                swap_stereo: c.edits.swap_stereo,
                remove_dc_offset: c.edits.remove_dc,
                normalize: c.normalize,
            };
            let lane: Vec<_> = app.tracks[1].sample_instances.iter().map(of).collect();
            assert_eq!(lane, [edits, plain], "{label}, {when}");
            assert_eq!(shown_edits(app), (edits, edits.reverse), "{label}, {when}");
        };
        click_pill(&mut app, label);
        expect(&app, edits, "clicked");
        undo_in_the_window(&mut app);
        expect(&app, plain, "undone");
        app.redo();
        expect(&app, edits, "redone");
    }
}

#[test]
fn the_kept_onsets_are_ticked_where_they_sound_and_counted_and_none_when_they_do_nothing() {
    let dropped = texts::text("sample_editor.onsets_dropped");
    let some = Some(vec![0.5, 0.75]);
    // The ratio, reversed, the edits, what the render kept; the ticks over the length, the text.
    #[rustfmt::skip]
    let rows = [
        (2.0, false, ClipEdits::PLAIN, some.clone(), vec![0.25, 0.375], Some("2 onsets")),
        (1.0, true, tuned(300, true, true), some.clone(), vec![0.5, 0.25], Some("2 onsets")),
        (2.0, true, ClipEdits::PLAIN, some.clone(), vec![0.75, 0.625], Some("2 onsets")),
        (2.0, false, ClipEdits::PLAIN, None, vec![], Some(dropped)),
        (2.0, false, tuned(0, false, false), some.clone(), vec![], None),
        (1.0, false, ClipEdits::PLAIN, some, vec![], None),
    ];
    for (ratio, reversed, edits, kept, ticks, says) in rows {
        let (_dir, mut app, id) = app_with_clip();
        let clip = &mut app.tracks[1].sample_instances[0];
        (clip.stretch, clip.reversed, clip.edits) = (ClipStretch::Ratio(ratio), reversed, edits);
        let key = crate::decoded_audio::ClipAudioKey::of(clip, f64::from(ratio));
        app.clip_audio.onsets.insert(key, kept);
        app.open_editor(EditorWindow::Sample(id));
        let shapes = window_shapes(&mut app);
        let color = theme::palette().onset_tick;
        let x = |s: egui::Shape| match s {
            egui::Shape::LineSegment { points, stroke } if stroke.color == color => {
                Some(points[0].x)
            }
            _ => None,
        };
        let drawn: Vec<f32> = flat_shapes(&shapes).into_iter().filter_map(x).collect();
        let wave = fills(&shapes, clip_content_color());
        let (left, right) = (wave[0].left(), wave.last().unwrap().right());
        let at = |x: &f32| (x - left) / (right - left);
        assert_eq!(drawn.len(), ticks.len(), "{ratio} {reversed} {edits:?}");
        let near = |(x, want): (&f32, &f32)| (at(x) - want).abs() < 0.002;
        assert!(drawn.iter().zip(&ticks).all(near), "{drawn:?} {ticks:?}");
        for text in ["2 onsets", dropped] {
            assert_eq!(find_text(&shapes, text).is_some(), says == Some(text));
        }
    }
}

#[test]
fn the_controls_stand_in_three_groups_over_the_readout() {
    let (_dir, mut app, id) = app_with_clip();
    app.open_editor(EditorWindow::Sample(id));
    let shapes = window_shapes(&mut app);
    let at = |label| find_text(&shapes, label).expect(label);
    let y = at("Normalize").center().y;
    let mut lines = flat_shapes(&shapes);
    lines.retain(|s| matches!(s, egui::Shape::LineSegment { .. }));
    let mut rules: Vec<_> = lines.iter().map(|s| s.visual_bounding_rect()).collect();
    rules.retain(|r| r.height() > 40.0 && r.y_range().contains(y)); // no knob's pointer
    assert_eq!(rules.len(), 2);
    let gain = knob_of(&shapes, "Gain");
    for [a, b, label, c] in [
        ["Normalize", "Reverse", "Step", "Keep length"],
        ["Remove DC", "Swap L/R", "Fine", "Keep onsets"],
    ] {
        let line = [at(a), at(b), at(label), knob_of(&shapes, label), at(c)];
        let level = |r: &egui::Rect| (r.center().y - line[0].center().y).abs() < 1.0;
        assert!(line.iter().all(level), "{line:?}");
        let row = [&[gain, rules[0]][..], &line[..2], &[rules[1]], &line[2..]].concat();
        let apart = row.windows(2).all(|w| w[0].right() < w[1].left());
        assert!(apart, "{row:?}");
    }
    let under = |a, b| (at(a).center().x - at(b).center().x).abs() < 1.0;
    assert!(under("Normalize", "Remove DC") && under("Reverse", "Swap L/R"));
    assert!(at("Normalize").bottom() < at("Remove DC").top() && at("Gain").bottom() < gain.top());
    let readout = at("Not stretched"); // the last line, inside the headless 10000 points' margin
    assert!(gain.bottom() < readout.top() && readout.bottom() <= 9992.0);
}

#[test]
fn a_gain_drag_is_one_undo_step_on_its_own_clip_and_the_row_fits_the_narrowest_window() {
    let (dir, mut app, id) = app_with_clip();
    app.create_sample_instance(1, &dir.join("hit.wav"), 8.0);
    let track = &app.tracks[1];
    let both = (track.sample_instances.iter())
        .map(|c| SelectedClipInstance::on_track(track.id, ClipKind::Sample, c.id));
    app.clip_selection.replace(both.collect());
    app.open_editor(EditorWindow::Sample(id));
    let gains = |app: &SlimphonicApp| [0, 1].map(|k| app.tracks[1].sample_instances[k].gain_db);
    let ctx = crate::fonts::context();
    let shapes = window_frame(&mut app, &ctx, Vec::new());
    // The rightmost label, its pill's padding (`pill_width_for`'s) and the window's margin.
    let last = find_text(&shapes, "Keep onsets").unwrap();
    assert!(last.right() + 24.0 < MIN_WINDOW_SIZE.x, "{last:?}");
    drag_knob(&mut app, "Gain", &[8.0, 16.0, 24.0]);
    let [dragged, neighbour] = gains(&app);
    // 24 px at the slice Gain knob's pace.
    assert!(
        (dragged - 5.184).abs() < 0.01 && neighbour == 0.0,
        "{dragged} {neighbour}"
    );
    app.undo();
    assert_eq!(gains(&app), [0.0, 0.0]);
}

#[test]
fn a_tune_frame_keeps_a_gain_set_since_its_press_and_after_a_refused_one_opens_its_own_step() {
    use crate::edit_history::GestureEdge::{Begin, Continue};
    let (_dir, mut app, id) = app_with_clip();
    let tune = |app: &mut SlimphonicApp, cents, edge| {
        app.set_sample_sound(1, id, tuned(cents, true, true), None, edge)
    };
    tune(&mut app, 100, Begin);
    app.edit_sample_clip(1, id, Begin, |c| c.gain_db = -6.0);
    tune(&mut app, 200, Continue);
    assert_eq!(app.tracks[1].sample_instances[0].gain_db, -6.0);
    let steps = app.undo.undo_stack.len();
    tune(&mut app, 200, Begin);
    tune(&mut app, 300, Continue);
    assert_eq!(app.undo.undo_stack.len(), steps + 1, "a step of its own");
}

#[test]
fn tune_fine_and_the_two_switches_are_each_one_undo_step() {
    for (label, before, after) in [
        ("Step", ClipEdits::PLAIN, tuned(700, false, true)),
        ("Fine", tuned(700, true, true), tuned(729, true, true)),
        ("Keep length", ClipEdits::PLAIN, tuned(0, true, true)),
        (
            "Keep onsets",
            tuned(700, true, true),
            tuned(700, true, false),
        ),
    ] {
        let (_dir, mut app, id) = app_with_clip();
        app.tracks[1].sample_instances[0].edits = before;
        app.open_editor(EditorWindow::Sample(id));
        let edits = |app: &SlimphonicApp| app.tracks[1].sample_instances[0].edits;
        if label.starts_with("Keep") {
            click_pill(&mut app, label);
        } else {
            drag_knob(&mut app, label, &[8.0, 16.0, 24.0]);
        }
        assert_eq!(edits(&app), after, "{label}");
        undo_in_the_window(&mut app);
        assert_eq!(edits(&app), before, "{label}, undone");
    }
}

#[test]
fn a_tape_tune_dragged_out_and_back_returns_the_exact_trim_and_length() {
    let (_dir, mut app, id) = app_with_clip();
    let clip = &mut app.tracks[1].sample_instances[0];
    clip.edits = tuned(0, false, true);
    (clip.trim_start, clip.length) = (0.3, PlacementLength::Pinned(0.7));
    let placement = clip.placement;
    app.open_editor(EditorWindow::Sample(id));
    let steps = app.undo.undo_stack.len();
    drag_knob(&mut app, "Step", &[8.0, 16.0, 24.0, 16.0, 8.0, 0.0]);
    assert_eq!(app.undo.undo_stack.len(), steps + 1);
    let clip = &app.tracks[1].sample_instances[0];
    assert_eq!(clip.edits, tuned(0, false, true));
    assert!(clip.placement == placement, "{:?}", clip.placement);
}

#[test]
fn a_greyed_switch_takes_no_click_and_keep_length_says_why() {
    let why = texts::text("sample_editor.keep_length_to_tempo");
    for (label, stretch, says) in [
        ("Keep onsets", ClipStretch::Off, false),
        ("Keep length", ClipStretch::ToTempo, true),
    ] {
        let (_dir, mut app, id) = app_with_clip();
        app.sample_library[0].tempo_bpm = Some(100.0);
        app.tracks[1].sample_instances[0].stretch = stretch;
        app.open_editor(EditorWindow::Sample(id));
        let steps = app.undo.undo_stack.len();
        let rested = click_pill(&mut app, label);
        assert_eq!(find_text(&rested, why).is_some(), says, "{label}");
        assert_eq!(app.undo.undo_stack.len(), steps, "{label}");
    }
}

#[test]
fn a_fine_past_half_a_semitone_stays_where_it_was_put() {
    for (cents, set, shown) in [
        (780, (7, 80), (7, 80)),
        (780, (0, 0), (8, -20)),
        (2500, (0, 0), (24, 100)),
    ] {
        assert_eq!(tune_knobs(cents, set), shown, "{cents} {set:?}");
    }
}

#[test]
fn reverse_is_greyed_with_its_reason_from_a_minute_on() {
    let why = texts::text("sample_editor.reverse_too_long");
    for (frames, reverses) in [(60 * 44_100 - 1, true), (60 * 44_100, false)] {
        let (_dir, mut app, id) = app_with_clip();
        app.sample_library[0].original_frames = Some((44_100, frames));
        app.open_editor(EditorWindow::Sample(id));
        let rested = click_pill(&mut app, "Reverse");
        assert_eq!(find_text(&rested, why).is_none(), reverses);
        assert_eq!(shown_edits(&app).0.reverse, reverses);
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
