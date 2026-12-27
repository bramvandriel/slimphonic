use super::*;

/// A height button's rect on track `id`, if the last frame drew it.
fn height_button(ctx: &egui::Context, id: u64, step: HeightStep) -> Option<egui::Rect> {
    ctx.data(|d| d.get_temp(egui::Id::new(("height_button_probe", id, step))))
}

/// Plan 2.5: the +/- buttons show on selected rows only (minus and
/// plus at Standard, minus alone at Expanded); a press moves every
/// selected track to the pressed track's next state, one undo step
/// each, and never reaches the lane under it.
#[test]
fn height_buttons_show_on_selected_rows_and_step_the_whole_selection() {
    use HeightStep::{Larger, Smaller};
    let (mut app, _, _) = empty_instruments(4);
    let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
    app.click_track(0, crate::track_selection::ClickMods::Plain);
    app.click_track(2, crate::track_selection::ClickMods::Toggle);
    app.tracks[2].height.state = HeightState::Expanded;
    app.refresh_track_layout();
    let fresh = crate::fonts::context();
    let probe = layout_at(&mut app, &fresh, 1200.0);
    assert!(height_button(&fresh, ids[0], Smaller).is_some());
    assert!(height_button(&fresh, ids[0], Larger).is_some());
    assert!(height_button(&fresh, ids[2], Smaller).is_some());
    assert!(
        height_button(&fresh, ids[2], Larger).is_none(),
        "nothing above Expanded"
    );
    for i in [1, 3] {
        assert!(
            height_button(&fresh, ids[i], Smaller).is_none(),
            "row {i} unselected"
        );
        assert!(
            height_button(&fresh, ids[i], Larger).is_none(),
            "row {i} unselected"
        );
    }
    // At the lane's right edge.
    let minus = |i: usize| height_button(&fresh, ids[i], Smaller).unwrap();
    let (row0, lane0) = probe.rows[0];
    assert!(lane0.contains_rect(minus(0)) && minus(0).right() < lane0.right());
    assert!(row0.contains_rect(minus(0)));
    // Round, stacked with the gap between.
    let plus0 = height_button(&fresh, ids[0], Larger).unwrap();
    let d = HEIGHT_BUTTON_DIAMETER;
    for r in [plus0, minus(0)] {
        assert_eq!((r.width(), r.height()), (d, d));
    }
    assert!(d >= 14.0);
    assert_eq!(plus0.center().x, minus(0).center().x);
    assert_eq!(plus0.top() - minus(0).bottom(), HEIGHT_BUTTON_GAP);
    // The stack fits the Standard band.
    assert!(plus0.bottom() - minus(0).top() <= app.tracks_view.track_layout_config.standard_height);
    // Each glyph is centred on its circle.
    for (step, r) in [(Larger, plus0), (Smaller, minus(0))] {
        let galley: Option<egui::Rect> =
            fresh.data(|dt| dt.get_temp(egui::Id::new(("height_glyph_probe", ids[0], step))));
        let galley = galley.expect("glyph probe");
        assert!((galley.center() - r.center()).length() < 0.5);
    }

    // Minus on the Standard row: both selected tracks collapse.
    let depth = app.undo.undo_stack.len();
    let primary = egui::PointerButton::Primary;
    click_with(
        &mut app,
        &fresh,
        minus(0).center(),
        primary,
        egui::Modifiers::NONE,
    );
    let states = |app: &SlimphonicApp| -> Vec<HeightState> {
        app.tracks.iter().map(|t| t.height.state).collect()
    };
    use HeightState::*;
    assert_eq!(states(&app), vec![Collapsed, Standard, Collapsed, Standard]);
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    assert_eq!(selected_rows(&app), vec![0, 2], "the selection is kept");
    app.undo();
    assert_eq!(states(&app), vec![Standard, Standard, Expanded, Standard]);
    // The app lays out every frame; a lone pane doesn't.
    app.refresh_track_layout();

    // Plus on the Standard row: both expand.
    // egui hit-tests against last frame's widgets: let the restored
    // rows be drawn once, as they would be before anyone clicks.
    layout_at(&mut app, &fresh, 1200.0);
    let plus = height_button(&fresh, ids[0], Larger).unwrap();
    click_with(
        &mut app,
        &fresh,
        plus.center(),
        primary,
        egui::Modifiers::NONE,
    );
    assert_eq!(states(&app), vec![Expanded, Standard, Expanded, Standard]);
    assert_eq!(app.undo.undo_stack.len(), depth + 1);
    // Minus on an Expanded row: both back to Standard.
    let probe = layout_at(&mut app, &fresh, 1200.0);
    assert_eq!(probe.rows[0].0.height(), 76.0);
    click_with(
        &mut app,
        &fresh,
        minus(2).center(),
        primary,
        egui::Modifiers::NONE,
    );
    assert_eq!(states(&app), vec![Standard; 4]);
    assert_eq!(app.undo.undo_stack.len(), depth + 2);

    // A click on the lane beside the buttons is still the lane's.
    let beside = minus(0).center() - egui::vec2(60.0, 0.0);
    click_with(&mut app, &fresh, beside, primary, egui::Modifiers::NONE);
    assert_eq!(selected_rows(&app), vec![0]);
    assert_eq!(app.undo.undo_stack.len(), depth + 2);
}

#[test]
fn height_buttons_stay_put_as_a_row_expands_minus_nearest_its_fixed_edge() {
    use InstrumentKind::{Bus, Reference};
    for (kind, minus_on_top) in [(Bus, true), (Reference, false)] {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let i = app.add_track(kind);
        app.click_track(i, crate::track_selection::ClickMods::Plain);
        let [standard, expanded] = [HeightState::Standard, HeightState::Expanded].map(|state| {
            app.tracks[i].height.state = state;
            app.refresh_track_layout();
            let ctx = crate::fonts::context();
            layout_at(&mut app, &ctx, 1200.0);
            [HeightStep::Smaller, HeightStep::Larger]
                .map(|step| height_button(&ctx, app.tracks[i].id, step).map(|r| r.center().y))
        });
        assert_eq!(standard[0].unwrap() < standard[1].unwrap(), minus_on_top);
        assert_eq!(expanded, [standard[0], None], "minus stays where it was");
    }
}

/// A drawn waveform scales with its clip: the same audio fills a clip
/// twice as tall to twice the height (the lane's LOD code is driven by
/// the clip rect alone, so an Expanded row needs nothing of its own).
#[test]
fn a_waveform_fills_a_taller_clip() {
    let buckets = vec![[-1.0, 1.0, -1.0, 1.0]; 64];
    let view = TimelineView::new(1.0, 0.0, 4.0);
    let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 200.0));
    let span = |height: f32| {
        let ctx = crate::fonts::context();
        let clip = egui::Rect::from_min_size(egui::pos2(10.0, 0.0), egui::vec2(200.0, height));
        let output = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            let ctx = &ui.ctx().clone();
            let painter = ctx.layer_painter(egui::LayerId::background());
            draw_clip_waveform(
                &painter,
                view,
                &crate::tempo_map::TempoMap::flat(240.0),
                lane,
                clip,
                0.0,
                0.0,
                0.0,
                4.0,
                None,
                false,
                0.25,
                &buckets,
                64.0,
                2,
                egui::Color32::WHITE,
                1.0,
                1.0,
                None,
                None,
            );
        });
        let rects: Vec<egui::Rect> = flat_shapes(&output.shapes)
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Rect(r) => Some(r.rect),
                _ => None,
            })
            .collect();
        assert!(!rects.is_empty());
        let top = rects.iter().map(|r| r.top()).fold(f32::INFINITY, f32::min);
        let bottom = rects
            .iter()
            .map(|r| r.bottom())
            .fold(f32::NEG_INFINITY, f32::max);
        bottom - top
    };
    let (standard, expanded) = (span(35.0), span(73.0));
    assert!(
        (expanded - (standard + 38.0)).abs() < 0.01,
        "{standard} -> {expanded}: the waveform grows with its clip"
    );
}

/// Zoomed in past the overview, a clip with its render draws the render's frames; zoomed
/// out it keeps the overview. Here the overview is full scale and the render silent, so
/// only the zoomed-in draw is flat.
#[test]
fn a_clip_zoomed_in_past_its_overview_draws_its_frames() {
    let buckets = vec![[-1.0, 1.0, -1.0, 1.0]; 256];
    let buffer = crate::audio::AudioBuffer {
        samples: vec![0.0; 48_000 * 2],
        frames: 48_000,
    };
    let frames = ClipFrames {
        buffer: &buffer,
        rate: 48_000.0,
        song_secs_per_beat: 0.5,
    };
    let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 60.0));
    let tallest = |visible_beats: f32| {
        let view = TimelineView::new(visible_beats / 4.0, 0.5, 4.0);
        let ctx = crate::fonts::context();
        let output = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            let ctx = &ui.ctx().clone();
            let painter = ctx.layer_painter(egui::LayerId::background());
            draw_clip_waveform(
                &painter,
                view,
                &crate::tempo_map::TempoMap::flat(120.0),
                lane,
                lane,
                0.0,
                0.0,
                0.0,
                2.0,
                None,
                false,
                0.5,
                &buckets,
                256.0,
                2,
                egui::Color32::WHITE,
                1.0,
                1.0,
                Some(frames),
                None,
            );
        });
        flat_shapes(&output.shapes)
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Rect(r) => Some(r.rect.height()),
                _ => None,
            })
            .fold(0.0, f32::max)
    };
    // 1 beat over 1000 px: 128 buckets, too coarse; 0.1 beat (50 ms) even more so.
    assert!(tallest(0.1) < 1.0, "the silent render");
    // 2 beats over 1000 px: 256 buckets cover 1000 px only at 0.256 a column; still frames.
    assert!(tallest(2.0) < 1.0);
    // 16 beats: the clip's 2 beats span 125 px, two buckets a column: the overview.
    assert!(tallest(16.0) > 20.0, "the overview");
}

/// The waveform is drawn at true playtime: an untrimmed sample clip
/// is 2 s of audio, so its box is 4 beats wide at 120 bpm and 2 beats
/// at 60, and the waveform fills the whole box both times.
#[test]
fn a_waveform_fills_its_untrimmed_clip_at_any_tempo() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let track = app.add_track(InstrumentKind::Sample);
    let path = temp_wav("waveform_fills_untrimmed", 44100, 88200);
    app.create_sample_instance(track, &path, 0.0);
    let _ = std::fs::remove_file(&path);
    app.sample_library[0].natural_length_secs = 2.0;
    app.sample_library[0].overview = Some(crate::waveform_overview::WaveformOverview {
        channels: 2,
        buckets_per_second: 100.0,
        buckets: vec![[-1.0, 1.0, -1.0, 1.0]; 200],
    });
    let wave = crate::ui::tracks::clip_content_color();
    let ctx = crate::fonts::context();
    for (tempo, beats) in [(120.0, 4.0), (60.0, 2.0)] {
        app.tempo_bpm = tempo;
        let (left, right, _) = placement_spans(&mut app, &ctx)[0];
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let output = crate::headless_frame::run_frame(
            &ctx,
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                app.draw_central_panel(ui);
            },
        );
        assert!(
            (app.tracks[track].sample_instances[0]
                .length_beats(&app.sample_library, &app.played_map())
                - beats)
                .abs()
                < 0.01
        );
        let xs: Vec<(f32, f32)> = flat_shapes(&output.shapes)
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Rect(r) if r.fill == wave => Some((r.rect.left(), r.rect.right())),
                _ => None,
            })
            .collect();
        assert!(!xs.is_empty(), "a waveform is drawn at {tempo} bpm");
        let first = xs.iter().map(|x| x.0).fold(f32::INFINITY, f32::min);
        let last = xs.iter().map(|x| x.1).fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (first - left).abs() < 3.0 && (last - right).abs() < 3.0,
            "{tempo} bpm: waveform {first}..{last} vs box {left}..{right}"
        );
    }
}

/// A clip cropped longer than its sample (the box past the audio's end)
/// draws its waveform only as long as it plays: 2 s of audio at 120 bpm is
/// 4 beats of waveform in an 8-beat box, the rest bare.
#[test]
fn a_waveform_stops_where_a_cropped_longer_clip_stops_playing() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let track = app.add_track(InstrumentKind::Sample);
    let path = temp_wav("waveform_cropped_longer", 44100, 88200);
    app.create_sample_instance(track, &path, 0.0);
    let _ = std::fs::remove_file(&path);
    app.sample_library[0].natural_length_secs = 2.0;
    app.sample_library[0].overview = Some(crate::waveform_overview::WaveformOverview {
        channels: 2,
        buckets_per_second: 100.0,
        buckets: vec![[-1.0, 1.0, -1.0, 1.0]; 200],
    });
    app.tempo_bpm = 120.0;
    app.tracks[track].sample_instances[0].placement.length =
        crate::clip_placement::PlacementLength::Pinned(8.0);
    let wave = crate::ui::tracks::clip_content_color();
    let ctx = crate::fonts::context();
    let (left, right, _) = placement_spans(&mut app, &ctx)[0];
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let output = crate::headless_frame::run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            app.draw_central_panel(ui);
        },
    );
    let last = flat_shapes(&output.shapes)
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Rect(r) if r.fill == wave => Some(r.rect.right()),
            _ => None,
        })
        .fold(f32::NEG_INFINITY, f32::max);
    let half = left + (right - left) / 2.0;
    assert!(
        (last - half).abs() < 3.0,
        "waveform ends at {last}, the audio at {half}, the box at {right}"
    );
}

/// The fold control the last frame drew on track `id`: its area, the
/// member count and whether the Group was folded.
pub(super) fn fold_control(ctx: &egui::Context, id: u64) -> Option<(egui::Rect, usize, bool)> {
    ctx.data(|d| d.get_temp(egui::Id::new(("fold_control_probe", id))))
}

/// The texts a frame painted inside `area`.
fn texts_in(app: &mut SlimphonicApp, ctx: &egui::Context, area: egui::Rect) -> Vec<String> {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| {
        app.draw_central_panel(ui);
    });
    flat_shapes(&output.shapes)
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Text(t) if area.contains(t.visual_bounding_rect().center()) => {
                Some(t.galley.text().to_string())
            }
            _ => None,
        })
        .collect()
}

/// An empty Group has no triangle and no click; one that holds tracks
/// does.
#[test]
fn only_a_group_holding_tracks_shows_the_triangle() {
    assert!(!header::fold_control_shown(0));
    assert!(header::fold_control_shown(1));
    let (mut app, _, _) = empty_instruments(2);
    let empty = app.add_group_track();
    let empty_id = app.tracks[empty].id;
    app.selection = crate::Selection::None;
    app.refresh_track_layout();
    let ctx = crate::fonts::context();
    layout_at(&mut app, &ctx, 1200.0);
    let (area, members, _) = fold_control(&ctx, empty_id).expect("a Group header");
    assert_eq!(members, 0);
    click_with(
        &mut app,
        &ctx,
        area.center(),
        egui::PointerButton::Primary,
        egui::Modifiers::NONE,
    );
    assert!(!app.tracks[empty].folded, "the click folds nothing");
}

/// A Group follows the colour convention: name-derived (never grey),
/// following a rename, and the user's pick wins. Colours are derived,
/// so a project opened with a Group (which saves no colour of its own)
/// gets it the same way.
#[test]
fn a_group_is_coloured_by_its_name_and_the_pick_wins() {
    let (mut app, _, _) = empty_instruments(2);
    let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
    let g = app.group_tracks(&ids).unwrap();
    let idx = app.tracks.iter().position(|t| t.id == g).unwrap();
    assert_eq!(
        track_color(&app.tracks[idx]),
        name_color::color_for_name(&app.tracks[idx].name)
    );
    app.tracks[idx].name = "Drums".into();
    assert_eq!(
        track_color(&app.tracks[idx]),
        name_color::color_for_name("Drums")
    );
    let pick = egui::Color32::from_rgb(1, 2, 3);
    app.tracks[idx].color_override = Some(pick);
    assert_eq!(track_color(&app.tracks[idx]), pick);
}

/// A selected Bus row's lane area paints nothing of its own: the row's
/// background shows through.
#[test]
fn a_bus_rows_lane_area_paints_no_placeholder() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    app.click_track(idx, crate::track_selection::ClickMods::Plain);
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let output = crate::headless_frame::run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            ..Default::default()
        },
        |ui| {
            app.draw_central_panel(ui);
        },
    );
    let row = probe.rows[0].0;
    let lane = egui::Rect::from_min_max(egui::pos2(row.right() - 300.0, row.top()), row.max);
    let extreme = theme::daw_visuals().extreme_bg_color;
    let filled: Vec<_> = flat_shapes(&output.shapes)
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Rect(r)
                if lane.contains_rect(r.rect) && r.fill != egui::Color32::TRANSPARENT =>
            {
                Some(r.fill)
            }
            _ => None,
        })
        .collect();
    assert!(!filled.contains(&extreme), "no dark block: {filled:?}");
}

/// Plan 2.1, default 7, on a real frame: only a Group header has the
/// fold triangle, left of its name; a click folds the Group (its
/// members drawn as lines, its header unchanged, no number beside
/// the triangle) and another unfolds it, one undo step
/// each.
#[test]
fn the_fold_triangle_folds_and_unfolds_a_group() {
    let (mut app, _, _) = empty_instruments(3);
    let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
    let g = app.group_tracks(&[ids[0], ids[1]]).unwrap();
    app.selection = crate::Selection::None;
    app.undo.undo_stack.clear();
    app.refresh_track_layout();
    let ctx = crate::fonts::context();
    let open = layout_at(&mut app, &ctx, 1200.0);
    for &id in &ids {
        assert!(
            fold_control(&ctx, id).is_none_or(|(_, members, _)| members == 0),
            "track {id}: no triangle"
        );
    }
    let (area, members, folded) = fold_control(&ctx, g).expect("on the Group header");
    assert_eq!((members, folded), (2, false));
    let header = open.rows[0].0;
    assert!(header.contains_rect(area));
    assert!(
        area.right() <= name_pos(&open, 0).x - NAME_COL_WIDTH / 2.0,
        "left of the name, which doesn't move"
    );

    click_with(
        &mut app,
        &ctx,
        area.center(),
        egui::PointerButton::Primary,
        egui::Modifiers::NONE,
    );
    assert!(app.tracks[0].folded);
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");
    app.refresh_track_layout();
    let folded_probe = layout_at(&mut app, &ctx, 1200.0);
    let collapsed = crate::settings::TrackLayoutConfig::DEFAULT.collapsed_height;
    assert_eq!(folded_probe.rows[0].0, header, "the header is unchanged");
    assert_eq!(folded_probe.rows[1].0.height(), collapsed);
    assert_eq!(folded_probe.rows[2].0.height(), collapsed);
    assert_eq!(folded_probe.rows[3].0.height(), 38.0, "outside the Group");
    assert_eq!(fold_control(&ctx, g).map(|c| (c.1, c.2)), Some((2, true)));
    assert!(
        texts_in(&mut app, &ctx, area).is_empty(),
        "a folded Group draws its triangle and no number"
    );
    assert_eq!(
        selected_rows(&app),
        Vec::<usize>::new(),
        "no selecting click"
    );

    click_with(
        &mut app,
        &ctx,
        area.center(),
        egui::PointerButton::Primary,
        egui::Modifiers::NONE,
    );
    assert!(!app.tracks[0].folded);
    assert_eq!(app.undo.undo_stack.len(), 2);
    app.refresh_track_layout();
    let reopened = layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(reopened.rows, open.rows);
    assert!(texts_in(&mut app, &ctx, area).is_empty());
}

/// A double-click on a Group's placeholder lane, name or header folds it as its triangle
/// does.
#[test]
fn a_double_click_on_a_groups_row_folds_it() {
    let (mut app, ctx, _) = empty_instruments(0);
    for _ in 0..2 {
        app.add_track(InstrumentKind::Sample);
    }
    let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
    app.group_tracks(&ids).unwrap();
    app.refresh_track_layout();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let (row, lane) = probe.rows[0];
    let header = egui::pos2(row.left() + 1.0, row.top() + 1.0);
    for (at, folded) in [
        (lane.center(), true),
        (name_pos(&probe, 0), false),
        (header, true),
    ] {
        for _ in 0..2 {
            click_with(
                &mut app,
                &ctx,
                at,
                egui::PointerButton::Primary,
                egui::Modifiers::NONE,
            );
        }
        assert_eq!(app.tracks[0].folded, folded, "at {at}");
        // Past the double-click time before the next pair.
        for _ in 0..30 {
            layout_at(&mut app, &ctx, 1200.0);
        }
    }
}

/// A track with Linked Automation Tracks has the Group's fold triangle,
/// left of its input knobs: a click folds them to lines (the track's own
/// row unchanged) and another unfolds them, one undo step each. A track
/// without any shows none and its gutter folds nothing.
#[test]
fn the_fold_triangle_folds_a_tracks_linked_automation() {
    let (mut app, _, _) = empty_instruments(2);
    let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
    let auto = app.add_automation_for(ids[0], true).unwrap();
    let auto_row = app.tracks.iter().position(|t| t.id == auto).unwrap();
    let plain_row = app.tracks.iter().position(|t| t.id == ids[1]).unwrap();
    app.selection = crate::Selection::None;
    app.undo.undo_stack.clear();
    app.refresh_track_layout();
    let ctx = crate::fonts::context();
    let open = layout_at(&mut app, &ctx, 1200.0);

    let (plain_area, members, _) = fold_control(&ctx, ids[1]).expect("probed");
    assert!(
        !header::fold_control_shown(members),
        "no linked track: no triangle"
    );
    click_with(
        &mut app,
        &ctx,
        plain_area.center(),
        egui::PointerButton::Primary,
        egui::Modifiers::NONE,
    );
    assert!(!app.tracks[plain_row].folded, "the click folds nothing");

    let (area, members, folded) = fold_control(&ctx, ids[0]).expect("the triangle");
    assert_eq!((members, folded), (1, false));
    let header = open.rows[0].0;
    assert!(header.contains_rect(area));
    let knobs: Option<(egui::Rect, egui::Rect)> =
        ctx.data(|d| d.get_temp(egui::Id::new(("input_knob_rects", ids[0]))));
    let (pan, _) = knobs.expect("an Instrument has input knobs");
    assert!(area.right() <= pan.left(), "left of the input knobs");

    app.undo.undo_stack.clear();
    click_with(
        &mut app,
        &ctx,
        area.center(),
        egui::PointerButton::Primary,
        egui::Modifiers::NONE,
    );
    assert!(app.tracks[0].folded);
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");
    app.refresh_track_layout();
    let collapsed = crate::settings::TrackLayoutConfig::DEFAULT.collapsed_height;
    let folded_probe = layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(
        folded_probe.rows[0].0, header,
        "the track's own row is unchanged"
    );
    assert_eq!(folded_probe.rows[auto_row].0.height(), collapsed);
    // The Mixer places its rows from the same layout.
    assert_eq!(
        app.tracks_view.track_layout.row(auto_row).unwrap().state,
        crate::track_layout::HeightState::Collapsed
    );
    assert_eq!(
        fold_control(&ctx, ids[0]).map(|c| (c.1, c.2)),
        Some((1, true))
    );

    click_with(
        &mut app,
        &ctx,
        area.center(),
        egui::PointerButton::Primary,
        egui::Modifiers::NONE,
    );
    assert!(!app.tracks[0].folded);
    assert_eq!(app.undo.undo_stack.len(), 2);
    app.refresh_track_layout();
    assert_eq!(layout_at(&mut app, &ctx, 1200.0).rows, open.rows);
}

/// An Instrument track holding a synth (row 0) above a Group of two
/// instrument tracks (row 1); `(app, ctx, probe)`.
fn instrument_above_group() -> (SlimphonicApp, egui::Context, TracksLayoutProbe) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.add_track(InstrumentKind::TriadicSynth);
    let a = app.add_empty_instrument_track();
    let b = app.add_empty_instrument_track();
    let ids = [app.tracks[a].id, app.tracks[b].id];
    app.group_tracks(&ids).expect("grouped");
    app.selection = crate::Selection::None;
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    (app, ctx, probe)
}

pub(super) fn double_click(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
    click(app, ctx, pos);
    click(app, ctx, pos);
}

pub(super) fn open_piano_rolls(app: &SlimphonicApp) -> Vec<u64> {
    app.midi_library
        .iter()
        .filter(|c| c.show_piano_roll)
        .map(|c| c.id)
        .collect()
}

/// Rows 0 (a synth Instrument track) and 1 (a Group holding an
/// instrument) take the same lane gestures: a double-click on empty
/// lane makes a clip and opens its piano roll, one on the clip opens
/// it again.
#[test]
fn double_clicks_on_an_instrument_lane_and_a_groups_lane_behave_alike() {
    for row in [0, 1] {
        let (mut app, ctx, probe) = instrument_above_group();
        let empty = lane_point(&view_of(&app), &probe, row, 9.0);
        double_click(&mut app, &ctx, empty);
        assert_eq!(app.tracks[row].midi_instances.len(), 1, "row {row}");
        let clip = app.tracks[row].midi_instances[0].midi_id;
        assert_eq!(open_piano_rolls(&app), vec![clip], "row {row}");

        let entry = app.midi_library.iter_mut().find(|c| c.id == clip).unwrap();
        entry.show_piano_roll = false;
        entry.discard_if_closed_empty = false;
        let on_clip = placement_centres(&mut app, &ctx)[0];
        double_click(&mut app, &ctx, on_clip);
        assert_eq!(open_piano_rolls(&app), vec![clip], "row {row}");
        assert_eq!(app.tracks[row].midi_instances.len(), 1, "no second clip");
    }
}

/// A double-click on a placed LFO-macher opens its editor (no point is added
/// to the stub curve); on empty space of the same lane it still starts a
/// drawn points clip.
#[test]
fn a_double_click_on_a_placed_lfo_macher_opens_its_editor() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let lane = app.add_automation_track();
    let clip = app.create_generated_automation_clip(Default::default());
    app.create_automation_instance(lane, clip, 0.0);
    let ctx = crate::fonts::context();
    frame(&mut app, &ctx, Vec::new());
    let on_clip = placement_centres(&mut app, &ctx)[0];
    let stub = app.automation_library[0].points.clone();
    double_click(&mut app, &ctx, on_clip);
    assert!(app.automation_library[0].show_editor, "the editor opened");
    assert_eq!(app.automation_library[0].points, stub, "no point was added");
    assert_eq!(app.automation_library.len(), 1);
    let empty = on_clip + egui::vec2(500.0, 0.0);
    double_click(&mut app, &ctx, empty);
    assert_eq!(
        app.automation_library.len(),
        2,
        "empty space made a drawn clip"
    );
    assert!(!app.automation_library[1].is_generated());
}

#[test]
fn delete_removes_a_groups_selected_clip() {
    let (mut app, ctx, _) = instrument_above_group();
    let group_id = app.tracks[1].id;
    let clip = place_closed_clip(&mut app, 1);
    let centre = placement_centres(&mut app, &ctx)[0];
    click(&mut app, &ctx, centre);
    let (idx, _) = app.selected_clip_instance().expect("the click selected it");
    assert_eq!(app.tracks[idx].id, group_id);
    frame(&mut app, &ctx, key(egui::Key::Delete));
    assert!(app.tracks[1].midi_instances.is_empty());
    assert!(
        app.midi_library.iter().any(|c| c.id == clip),
        "the library clip stays"
    );
}

/// A drag from an Instrument lane to the Group's lane moves the
/// placement, and back again.
#[test]
fn a_clip_drags_between_an_instrument_lane_and_a_groups_lane() {
    let (mut app, ctx, probe) = instrument_above_group();
    place_closed_clip(&mut app, 0);
    let instance = app.tracks[0].midi_instances[0].id;
    let (top, group) = (
        lane_point(&view_of(&app), &probe, 0, 1.0),
        lane_point(&view_of(&app), &probe, 1, 1.0),
    );
    drag(&mut app, &ctx, top, group, 0.2);
    assert!(app.tracks[0].midi_instances.is_empty());
    assert_eq!(app.tracks[1].midi_instances.len(), 1);
    assert_eq!(app.tracks[1].midi_instances[0].id, instance);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let (group, top) = (
        lane_point(&view_of(&app), &probe, 1, 1.0),
        lane_point(&view_of(&app), &probe, 0, 1.0),
    );
    drag(&mut app, &ctx, group, top, 0.2);
    assert_eq!(app.tracks[0].midi_instances.len(), 1);
    assert!(app.tracks[1].midi_instances.is_empty());
}

#[test]
fn dragging_one_of_three_selected_clips_moves_all_three_in_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (0, 12.0), (1, 8.0)]);
        app.clip_selection.extend(sels);
        let undo_depth = app.undo.undo_stack.len();
        drag_clip(&mut app, &ctx, (0, 4.0), (0, 7.0), egui::Modifiers::NONE);
        assert_eq!(midi_starts(&app, 0), vec![6.0, 14.0]);
        assert_eq!(midi_starts(&app, 1), vec![10.0]);
        assert_eq!(app.clip_selection_resolved().len(), 3, "still selected");
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
        app.undo();
        assert_eq!(midi_starts(&app, 0), vec![4.0, 12.0]);
        assert_eq!(midi_starts(&app, 1), vec![8.0]);
    });
}

#[test]
fn a_set_dropped_on_another_tracks_row_moves_in_time_only() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (0, 12.0), (1, 8.0)]);
        app.clip_selection.extend(sels);
        drag_clip(&mut app, &ctx, (0, 4.0), (2, 7.0), egui::Modifiers::NONE);
        assert_eq!(midi_starts(&app, 0), vec![6.0, 14.0]);
        assert_eq!(midi_starts(&app, 1), vec![10.0]);
        assert!(app.tracks[2].midi_instances.is_empty());
    });
}

#[test]
fn a_set_dragged_before_the_song_start_stops_with_its_earliest_clip_at_zero() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 1.0), (0, 8.0), (1, 4.0)]);
        app.clip_selection.extend(sels);
        // The clip at 8 is grabbed in its middle (cursor 9) and dragged to 1.
        drag_clip(&mut app, &ctx, (0, 8.0), (0, 1.0), egui::Modifiers::NONE);
        assert_eq!(midi_starts(&app, 0), vec![0.0, 7.0]);
        assert_eq!(midi_starts(&app, 1), vec![3.0]);
    });
}

#[test]
fn a_copy_drag_of_a_selected_set_moves_three_copies_and_selects_them() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (0, 12.0), (1, 8.0)]);
        app.clip_selection.extend(sels.clone());
        let undo_depth = app.undo.undo_stack.len();
        drag_clip(&mut app, &ctx, (0, 4.0), (0, 7.0), egui::Modifiers::COMMAND);
        let mut row0 = midi_starts(&app, 0);
        row0.sort_by(f32::total_cmp);
        assert_eq!(row0, vec![4.0, 6.0, 12.0, 14.0], "originals stay");
        let mut row1 = midi_starts(&app, 1);
        row1.sort_by(f32::total_cmp);
        assert_eq!(row1, vec![8.0, 10.0]);
        let selected: Vec<_> = app.clip_selection.iter().copied().collect();
        assert_eq!(selected.len(), 3);
        assert!(selected.iter().all(|s| !sels.contains(s)), "the copies");
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
        app.undo();
        assert_eq!(midi_starts(&app, 0), vec![4.0, 12.0]);
        assert_eq!(midi_starts(&app, 1), vec![8.0]);
    });
}

/// One frame with Ctrl held and `key` pressed.
fn frame_ctrl_key(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    key: egui::Key,
) -> egui::FullOutput {
    crate::headless_frame::run_frame(ctx, crate::headless_frame::ctrl_key_input(key), |ui| {
        app.draw_central_panel(ui);
    })
}

/// Four Instrument tracks, clips at 2 (row 0) and 3 (row 1) selected.
fn two_clips_for_the_clipboard() -> (SlimphonicApp, egui::Context) {
    let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 2.0), (1, 3.0)]);
    app.add_empty_instrument_track();
    app.clip_selection.extend(sels);
    (app, ctx)
}

#[test]
fn a_clip_copy_or_cut_leaves_a_marker_on_the_os_clipboard_so_paste_arrives() {
    use crate::headless_frame::copied_texts;
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx) = two_clips_for_the_clipboard();
        let copy = frame_ctrl_key(&mut app, &ctx, egui::Key::C);
        assert_eq!(copied_texts(&copy), ["Slimphonic clips"]);
        let cut = frame_ctrl_key(&mut app, &ctx, egui::Key::X);
        assert_eq!(copied_texts(&cut), ["Slimphonic clips"]);
        let nothing = frame_ctrl_key(&mut app, &ctx, egui::Key::C);
        assert!(
            copied_texts(&nothing).is_empty(),
            "nothing selected, nothing copied"
        );
    });
}

#[test]
fn ctrl_v_pastes_the_copied_block_at_the_playhead_on_the_selected_track_in_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx) = two_clips_for_the_clipboard();
        frame_ctrl_key(&mut app, &ctx, egui::Key::C);
        app.playhead_beats = 8.0;
        app.selection = crate::Selection::single(app.tracks[2].id);
        let undo_depth = app.undo.undo_stack.len();
        frame_ctrl_key(&mut app, &ctx, egui::Key::V);
        assert_eq!(midi_starts(&app, 2), vec![8.0]);
        assert_eq!(midi_starts(&app, 3), vec![9.0]);
        assert_eq!(midi_starts(&app, 0), vec![2.0], "the originals stay");
        let selected: Vec<_> = app.clip_selection.iter().copied().collect();
        assert_eq!(selected.len(), 2);
        assert!(selected
            .iter()
            .all(|s| s.track_id() == Some(app.tracks[2].id)
                || s.track_id() == Some(app.tracks[3].id)));
        assert_eq!(app.clip_selection_resolved().len(), 2, "live selection");
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
        app.undo();
        assert!(app.tracks[2].midi_instances.is_empty());
        assert!(app.tracks[3].midi_instances.is_empty());
    });
}

#[test]
fn a_paste_row_that_cannot_hold_the_clip_is_skipped_and_reported() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx) = two_clips_for_the_clipboard();
        app.tracks[3].kind = crate::TrackKind::Sample;
        frame_ctrl_key(&mut app, &ctx, egui::Key::C);
        app.playhead_beats = 8.0;
        app.selection = crate::Selection::single(app.tracks[2].id);
        frame_ctrl_key(&mut app, &ctx, egui::Key::V);
        assert_eq!(midi_starts(&app, 2), vec![8.0]);
        assert!(app.tracks[3].midi_instances.is_empty());
        let message = app.status.text().unwrap_or_default().to_string();
        assert!(message.contains("1 skipped"), "{message}");
    });
}

#[test]
fn ctrl_x_removes_the_originals_in_one_undo_step_and_the_paste_still_works() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx) = two_clips_for_the_clipboard();
        let undo_depth = app.undo.undo_stack.len();
        frame_ctrl_key(&mut app, &ctx, egui::Key::X);
        assert!(app.tracks[0].midi_instances.is_empty());
        assert!(app.tracks[1].midi_instances.is_empty());
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
        app.undo();
        assert_eq!(midi_starts(&app, 0), vec![2.0]);
        assert_eq!(midi_starts(&app, 1), vec![3.0]);
        app.playhead_beats = 6.0;
        app.selection = crate::Selection::None;
        frame_ctrl_key(&mut app, &ctx, egui::Key::V);
        assert_eq!(midi_starts(&app, 0), vec![2.0, 6.0]);
        assert_eq!(midi_starts(&app, 1), vec![3.0, 7.0]);
    });
}

#[test]
fn pasting_after_a_cut_with_no_track_selected_lands_on_the_source_rows() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx) = two_clips_for_the_clipboard();
        frame_ctrl_key(&mut app, &ctx, egui::Key::X);
        app.playhead_beats = 8.0;
        app.selection = crate::Selection::None;
        frame_ctrl_key(&mut app, &ctx, egui::Key::V);
        assert_eq!(midi_starts(&app, 0), vec![8.0]);
        assert_eq!(midi_starts(&app, 1), vec![9.0]);
    });
}

#[test]
fn pasting_an_empty_clipboard_changes_nothing_and_takes_no_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx) = two_clips_for_the_clipboard();
        app.clip_selection.clear();
        app.selection = crate::Selection::single(app.tracks[2].id);
        let undo_depth = app.undo.undo_stack.len();
        frame_ctrl_key(&mut app, &ctx, egui::Key::V);
        assert_eq!(app.undo.undo_stack.len(), undo_depth);
        assert!(app.tracks[2].midi_instances.is_empty());
    });
}

#[test]
fn ctrl_d_on_two_selected_clips_copies_the_block_after_itself() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 0.0), (1, 1.0)]);
        app.clip_selection.extend(sels.clone());
        let undo_depth = app.undo.undo_stack.len();
        frame_ctrl_d(&mut app, &ctx);
        assert_eq!(midi_starts(&app, 0), vec![0.0, 3.0]);
        assert_eq!(midi_starts(&app, 1), vec![1.0, 4.0]);
        let selected: Vec<_> = app.clip_selection.iter().copied().collect();
        assert_eq!(selected.len(), 2);
        assert!(selected.iter().all(|s| !sels.contains(s)), "the copies");
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
    });
}

#[test]
fn dragging_an_unselected_clip_moves_only_it_and_selects_only_it() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (0, 12.0), (1, 8.0)]);
        app.clip_selection.extend(sels[..2].iter().copied());
        drag_clip(&mut app, &ctx, (1, 8.0), (1, 11.0), egui::Modifiers::NONE);
        assert_eq!(midi_starts(&app, 0), vec![4.0, 12.0]);
        assert_eq!(midi_starts(&app, 1), vec![10.0]);
        let selected: Vec<_> = app.clip_selection.iter().copied().collect();
        assert_eq!(selected, vec![sels[2]]);
    });
}

/// The Group's name button keeps the Group's own behaviour: a click
/// selects it and a right-click opens no instrument picker, and no
/// editor opens or closes.
#[test]
fn a_groups_name_button_opens_no_instrument_picker() {
    let (mut app, ctx, probe) = instrument_above_group();
    let name = name_pos(&probe, 1);
    let picker = egui::Id::new(("pick_instrument_popup", app.tracks[1].id));
    let editors: Vec<bool> = app.tracks.iter().map(|t| t.view.show_editor).collect();
    click(&mut app, &ctx, name);
    assert!(!egui::Popup::is_id_open(&ctx, picker));
    let after: Vec<bool> = app.tracks.iter().map(|t| t.view.show_editor).collect();
    assert_eq!(after, editors, "no editor opened or closed");
    click_with(
        &mut app,
        &ctx,
        name,
        egui::PointerButton::Secondary,
        egui::Modifiers::NONE,
    );
    assert!(!egui::Popup::is_id_open(&ctx, picker));
}

/// A Group with no instrument below has no timeline: the placeholder
/// lane takes none of the gestures.
#[test]
fn a_group_without_an_instrument_has_no_lane_gestures() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let a = app.add_track(InstrumentKind::Bus);
    let b = app.add_track(InstrumentKind::Bus);
    let ids = [app.tracks[a].id, app.tracks[b].id];
    app.group_tracks(&ids).expect("grouped");
    app.selection = crate::Selection::None;
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let group = app
        .tracks
        .iter()
        .position(|t| t.kind == crate::TrackKind::Group)
        .unwrap();
    let empty = lane_point(&view_of(&app), &probe, group, 9.0);
    double_click(&mut app, &ctx, empty);
    assert!(app.tracks[group].midi_instances.is_empty());
    assert!(app.midi_library.is_empty());
    assert!(open_piano_rolls(&app).is_empty());
}

/// A Bus's name button opens its window the way an Instrument's opens its editor: the first
/// click selects, the next one (or a double-click) opens.
#[test]
fn a_bus_name_click_opens_its_window() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let bus = app.add_track(InstrumentKind::Bus);
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    double_click(&mut app, &ctx, name_pos(&probe, bus));
    assert!(app.tracks[bus].view.show_bus_window);
    assert_eq!(
        app.open_editor_window(),
        Some(crate::editor_window::EditorWindow::Bus(app.tracks[bus].id))
    );
}

#[test]
fn a_group_has_no_bus_window() {
    let (mut app, ctx, probe) = instrument_above_group();
    double_click(&mut app, &ctx, name_pos(&probe, 1));
    assert!(app.tracks.iter().all(|t| !t.view.show_bus_window));
}
