use super::*;

#[test]
fn a_name_drag_still_reorders_and_a_right_drag_from_an_empty_lane_still_erases() {
    let (mut app, ctx, probe) = empty_instruments(3);
    let first = app.tracks[0].id;
    drag(
        &mut app,
        &ctx,
        name_pos(&probe, 0),
        name_pos(&probe, 2),
        1.0,
    );
    assert_eq!(app.tracks[2].id, first, "the name drag moved the track");

    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    frame(&mut app, &ctx, Vec::new());
    let centres = placement_centres(&mut app, &ctx);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let before = placement_count(&app);
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let from = empty_lane_pos(&probe, 0);
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(from), press(from, true)],
    );
    frame(&mut app, &ctx, vec![egui::Event::PointerMoved(centres[0])]);
    frame(&mut app, &ctx, vec![press(centres[0], false)]);
    frame(&mut app, &ctx, Vec::new());
    assert_eq!(placement_count(&app), before - 1, "the clip was erased");
    let _ = std::fs::remove_file(path);
}

/// Mute lights `mute_active` for a user mute, the dimmer `mute_by_solo`
/// for a track only silenced by someone else's Solo.
#[test]
fn mute_shows_a_dimmer_red_when_only_another_tracks_solo_silences_it() {
    let ctx = crate::fonts::context();
    let frame_fills = |app: &mut SlimphonicApp| {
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
        let fills: Vec<_> = flat_shapes(&output.shapes)
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Rect(r) => Some(r.fill),
                _ => None,
            })
            .collect();
        (
            fills.contains(&theme::palette().mute_active),
            fills.contains(&theme::palette().mute_by_solo),
        )
    };
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let a = app.add_empty_instrument_track();
    let b = app.add_empty_instrument_track();
    assert_eq!(frame_fills(&mut app), (false, false), "neither");
    app.tracks[a].muted = true;
    assert_eq!(frame_fills(&mut app), (true, false), "user-muted");
    app.tracks[a].muted = false;
    app.tracks[b].solo = true;
    app.recompute_daw_mutes();
    assert_eq!(frame_fills(&mut app), (false, true), "solo-muted");
}

/// Select an Instrument inside a Group: the Group's row paints the dimmed
/// background but its name pill stays unlit; the Instrument's pill
/// lights; the Group's bar on the Instrument is lit.
#[test]
fn a_highlighted_group_row_paints_the_dim_background_and_an_unlit_pill() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let first = app.add_empty_instrument_track();
    let inst = app.tracks[first].id;
    let group = app.group_tracks(&[inst]).expect("grouped");
    assert_eq!(app.track_order()[..2], [group, inst]);
    app.click_track(1, crate::track_selection::ClickMods::Plain);
    assert!(app.selection.contains(inst) && !app.selection.contains(group));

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
    let shapes = flat_shapes(&output.shapes);
    let visuals = theme::daw_visuals();
    let fills_in = |area: egui::Rect, fill: egui::Color32| {
        shapes.iter().any(|s| match s {
            egui::Shape::Rect(r) => r.fill == fill && area.contains_rect(r.rect),
            _ => false,
        })
    };
    let group_bg = selected_row_color(&visuals, &app.tracks[0]);
    let inst_bg = selected_row_color(&visuals, &app.tracks[1]);
    let pill = |i: usize| {
        egui::Rect::from_center_size(name_pos(&probe, i), egui::vec2(NAME_COL_WIDTH, KNOB_SIZE))
            .expand(2.0)
    };
    // Dim background on both rows.
    assert!(fills_in(probe.rows[0].0.expand(1.0), group_bg));
    assert!(fills_in(probe.rows[1].0.expand(1.0), inst_bg));
    // The pill: lit only on the selected Instrument.
    assert!(!fills_in(pill(0), track_color(&app.tracks[0])));
    assert!(fills_in(pill(1), track_color(&app.tracks[1])));
    // The Instrument's bar is the Group's dimmed colour.
    let gutter = egui::Rect::from_min_size(
        probe.rows[1].0.min,
        egui::vec2(HEADER_GUTTER_WIDTH, probe.rows[1].0.height()),
    );
    assert!(fills_in(gutter, group_bg));
}

/// Plan 1.9 on a real frame: a Group > Instrument > Linked Automation
/// chain, the Group selected. The linked track's gutter holds two
/// bars (the Group's lit, the Instrument's plain), the Instrument's one
/// (lit), the Group's none; names and lanes keep the x of top-level
/// tracks of the same kind and name.
#[test]
/// Every kind's lane starts at the ruler's left edge at every scale:
/// at 1.5 an Instrument's and an Automation track's header used to end
/// a pixel later than a Samples track's, and their lanes followed it.
fn every_kinds_lane_starts_at_the_ruler() {
    use crate::InstrumentKind;
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    for kind in [
        InstrumentKind::TriadicSynth,
        InstrumentKind::Sample,
        InstrumentKind::Recording,
        InstrumentKind::Bus,
        InstrumentKind::Sampler,
    ] {
        let i = app.add_track(kind);
        if kind == InstrumentKind::Sample {
            let path =
                crate::app_samples::sample_clip_instance_tests::temp_wav("lane_align", 44100, 4410);
            app.create_sample_instance(i, &path, 0.0);
            std::fs::remove_file(&path).ok();
        }
    }
    app.add_automation_track();
    app.add_group_track();
    for ppp in [1.0, 1.25, 1.5, 2.0] {
        let ctx = crate::fonts::context_at(ppp);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let lefts: Vec<(crate::TrackKind, f32)> = app
            .tracks
            .iter()
            .zip(&probe.rows)
            .map(|(t, (_, lane))| (t.kind, lane.left()))
            .collect();
        assert!(
            lefts.iter().all(|(_, x)| *x == probe.ruler.left()),
            "at {ppp}x the ruler starts at {} but the lanes at {lefts:?}",
            probe.ruler.left()
        );
    }
}

#[test]
fn a_depth_two_row_paints_two_bars_and_nothing_moves() {
    use super::indent::{bar_fill, BarRole};
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let first = app.add_empty_instrument_track();
    let inst = app.tracks[first].id;
    app.add_empty_instrument_track();
    app.add_automation_track();
    let group = app.group_tracks(&[inst]).expect("grouped");
    let linked = app.add_automation_for(inst, true).expect("linked");
    let ids = app.track_order();
    let (top_inst, free_auto) = (ids[3], ids[4]);
    assert_eq!(ids[..3], [group, inst, linked]);
    for (id, name) in [
        (inst, "Same"),
        (top_inst, "Same"),
        (linked, "Auto"),
        (free_auto, "Auto"),
    ] {
        app.tracks.iter_mut().find(|t| t.id == id).unwrap().name = name.into();
    }
    app.click_track(0, crate::track_selection::ClickMods::Plain);
    assert!(app.selection.contains(group) && !app.selection.contains(inst));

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
    let shapes = flat_shapes(&output.shapes);
    let visuals = theme::daw_visuals();
    // The bar and the selected Group's row background are one colour.
    let group_bg = selected_row_color(&visuals, &app.tracks[0]);
    let lit = bar_fill(
        &visuals,
        BarRole::ParentLit,
        group_bg,
        crate::track_layout::HeightState::Standard,
    );
    let plain = bar_fill(
        &visuals,
        BarRole::Plain,
        egui::Color32::TRANSPARENT,
        crate::track_layout::HeightState::Standard,
    );
    // Filled rects inside row `i`'s gutter, left to right.
    let gutter_rects = |i: usize| {
        let row = probe.rows[i].0;
        let gutter =
            egui::Rect::from_min_size(row.min, egui::vec2(HEADER_GUTTER_WIDTH, row.height()));
        let mut rects: Vec<(egui::Rect, egui::Color32)> = shapes
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Rect(r)
                    if gutter.contains_rect(r.rect) && r.rect.width() < HEADER_GUTTER_WIDTH =>
                {
                    Some((r.rect, r.fill))
                }
                _ => None,
            })
            .collect();
        rects.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
        rects
    };
    assert!(gutter_rects(0).is_empty(), "the Group is level 0");
    let one = gutter_rects(1);
    assert_eq!(one.iter().map(|r| r.1).collect::<Vec<_>>(), vec![lit]);
    let two = gutter_rects(2);
    assert_eq!(
        two.iter().map(|r| r.1).collect::<Vec<_>>(),
        vec![lit, plain]
    );
    assert_eq!(two[0].0.left(), probe.rows[2].0.left());
    assert_eq!(two[0].0.x_range(), one[0].0.x_range(), "level 1 lines up");
    assert!(two[0].0.right() < two[1].0.left(), "side by side, apart");
    assert!(gutter_rects(3).is_empty() && gutter_rects(4).is_empty());

    // Lanes and names keep their x.
    let lane_left = probe.rows[0].1.left();
    assert!(probe.rows.iter().all(|(_, lane)| lane.left() == lane_left));
    let name_x = |i: usize, name: &str| {
        let row = probe.rows[i].0;
        shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::Text(t)
                    if t.galley.text() == name && row.y_range().contains(t.pos.y) =>
                {
                    Some(t.pos.x)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("row {i} draws {name}"))
    };
    assert_eq!(name_x(1, "Same"), name_x(3, "Same"));
    assert_eq!(name_x(2, "Auto"), name_x(4, "Auto"));

    // Dissolving the Group moves its members up a level, and their
    // bars follow: the Instrument has none, its linked track one.
    assert!(app.ungroup_tracks(&[group], crate::routing_graph::LeaveMode::Reroute));
    let bars = |id: u64| {
        super::indent::indent_bars(
            &app.tracks,
            id,
            |_| false,
            egui::Rect::ZERO,
            HEADER_GUTTER_WIDTH,
            app.tracks_view.track_layout_config.indent_bar_width,
        )
        .len()
    };
    assert_eq!((bars(inst), bars(linked)), (0, 1));
}

/// A right-button click at `pos` with `mods` held, through the eraser's own per-frame pass.
pub(super) fn right_click_with(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    pos: egui::Pos2,
    mods: egui::Modifiers,
) {
    let secondary = egui::PointerButton::Secondary;
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button: secondary,
        pressed,
        modifiers: mods,
    };
    let run = |app: &mut SlimphonicApp, events| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            modifiers: mods,
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.update_eraser(ctx);
            app.draw_central_panel(ui);
        });
    };
    run(app, vec![egui::Event::PointerMoved(pos), press(true)]);
    run(app, vec![press(false)]);
    run(app, Vec::new());
}

#[test]
fn a_right_button_eraser_press_clears_the_clip_selection_hit_or_miss() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let spots = placement_centres(&mut app, &ctx);
        select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
        assert_eq!(app.clip_selection.len(), 2);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        right_click_with(
            &mut app,
            &ctx,
            empty_lane_pos(&probe, 2),
            egui::Modifiers::NONE,
        );
        assert!(app.clip_selection.is_empty(), "a miss clears it");

        select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
        let before = placement_count(&app);
        right_click_with(&mut app, &ctx, spots[2], egui::Modifiers::NONE);
        assert_eq!(placement_count(&app), before - 1, "the hit clip is erased");
        assert!(app.clip_selection.is_empty(), "and the selection ends");
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_shift_right_click_that_opens_the_menu_keeps_the_clip_selection() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let spots = placement_centres(&mut app, &ctx);
        select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        right_click_with(
            &mut app,
            &ctx,
            empty_lane_pos(&probe, 2),
            egui::Modifiers::SHIFT,
        );
        assert_eq!(app.clip_selection.len(), 2);
        let _ = std::fs::remove_file(path);
    });
}

/// The populated app's Sample track lane and the screen span of its clip at beat 1.
fn sample_clip_box(app: &mut SlimphonicApp, ctx: &egui::Context) -> (egui::Rect, f32, f32) {
    let probe = layout_at(app, ctx, 1200.0);
    let lane = probe.rows[2].1;
    let view = view_of(app);
    let inst = &app.tracks[2].sample_instances[0];
    let len = inst.length_beats(&app.sample_library, &app.played_map());
    (
        lane,
        view.beat_to_x(lane, inst.start_beat),
        view.beat_to_x(lane, inst.start_beat + len),
    )
}

#[test]
fn a_right_press_on_a_fade_handle_resets_it_and_erases_nothing() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        assert_eq!(
            crate::controls::current().rmb_on_item(&egui::Modifiers::NONE),
            crate::controls::RmbAction::Delete,
            "an eraser scheme"
        );
        app.tracks[2].sample_instances[0].fade_in.manual_secs = Some(0.5);
        app.tracks[2].sample_instances[0].gain_db = -6.0;
        let (lane, x0, x1) = sample_clip_box(&mut app, &ctx);
        assert!(x1 - x0 > 60.0, "wide enough for the semicircle");
        let foot = view_of(&app).beat_to_x(lane, 1.0 + 0.5 * app.tempo_bpm / 60.0);
        let triangle = egui::pos2(foot + 2.0, lane.top() + 5.0);
        let semicircle = egui::pos2((x0 + x1) / 2.0, lane.bottom() - 4.0);
        let before = placement_count(&app);

        right_click_with(&mut app, &ctx, triangle, egui::Modifiers::NONE);
        assert_eq!(placement_count(&app), before, "the clip stays");
        assert_eq!(app.tracks[2].sample_instances[0].fade_in.manual_secs, None);

        right_click_with(&mut app, &ctx, semicircle, egui::Modifiers::NONE);
        assert_eq!(placement_count(&app), before, "the clip stays");
        assert_eq!(app.tracks[2].sample_instances[0].gain_db, 0.0);

        // Off the handles the same press still erases.
        right_click_with(
            &mut app,
            &ctx,
            egui::pos2((x0 + x1) / 2.0, lane.center().y),
            egui::Modifiers::NONE,
        );
        assert_eq!(placement_count(&app), before - 1);
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_fade_triangle_drag_pushes_the_other_fade_shorter_as_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let (lane, x0, x1) = sample_clip_box(&mut app, &ctx);
        let len = (app.tracks[2].sample_instances[0])
            .length_beats(&app.sample_library, &app.played_map())
            * 60.0
            / app.tempo_bpm;
        let fades = |app: &SlimphonicApp| {
            let c = &app.tracks[2].sample_instances[0];
            [c.fade_in, c.fade_out].map(|f| f.manual_secs.expect("manual") / len)
        };
        // Stored fade-in 40 %; the fade-out's stored value moves only when it no longer fits.
        // At 80 % the two are shown scaled to fit, the fade-in at a third.
        for (out, shown_in, to, want_out) in [
            (0.4, 0.4, 0.8, 0.2),
            (0.4, 0.4, 0.5, 0.4),
            (0.8, 1.0 / 3.0, 0.1, 0.8),
            (0.8, 1.0 / 3.0, 0.25, 2.0 / 3.0),
        ] {
            let clip = &mut app.tracks[2].sample_instances[0];
            clip.fade_in.manual_secs = Some(0.4 * len);
            clip.fade_out.manual_secs = Some(out * len);
            let start = egui::pos2(x0 + shown_in * (x1 - x0), lane.top() + 5.0);
            let steps = app.undo.undo_stack.len();
            drag_with(
                &mut app,
                &ctx,
                start,
                start + egui::vec2((to - shown_in) * (x1 - x0), 0.0),
                egui::Modifiers::NONE,
            );
            let [fin, fout] = fades(&app);
            assert!((fin - to).abs() < 0.02, "fade-in {fin}, want {to}");
            assert!((fout - want_out).abs() < 0.02, "fade-out {fout}");
            assert_eq!(app.undo.undo_stack.len(), steps + 1, "one step");
            assert_eq!(
                app.tracks[2].sample_instances[0].start_beat, 1.0,
                "not moved"
            );
            app.undo();
            let [fin, fout] = fades(&app);
            assert!((fin - 0.4).abs() < 1e-4 && (fout - out).abs() < 1e-4);
        }
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_pointer_drag_on_the_semicircle_changes_the_gain_in_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let (lane, x0, x1) = sample_clip_box(&mut app, &ctx);
        let start = egui::pos2((x0 + x1) / 2.0, lane.bottom() - 4.0);
        let steps = app.undo.undo_stack.len();
        drag_with(
            &mut app,
            &ctx,
            start,
            start + egui::vec2(0.0, -16.0),
            egui::Modifiers::NONE,
        );
        let gain = app.tracks[2].sample_instances[0].gain_db;
        assert!(gain > 1.0, "dragged up raises it: {gain}");
        assert_eq!(
            app.tracks[2].sample_instances[0].start_beat, 1.0,
            "not moved"
        );
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one step");
        app.undo();
        assert_eq!(app.tracks[2].sample_instances[0].gain_db, 0.0);
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn dragging_the_lower_right_grip_stretches_and_is_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let (lane, _, x1) = sample_clip_box(&mut app, &ctx);
        let before = app.tracks[2].sample_instances[0].length_beats(
            &app.sample_library,
            &crate::tempo_map::TempoMap::flat(120.0),
        );
        let start = egui::pos2(x1 - 4.0, lane.bottom() - 4.0);
        let steps = app.undo.undo_stack.len();
        drag_with(
            &mut app,
            &ctx,
            start,
            start + egui::vec2(40.0, 0.0),
            egui::Modifiers::NONE,
        );
        let inst = &app.tracks[2].sample_instances[0];
        let crate::clip_mix::ClipStretch::Ratio(ratio) = inst.stretch else {
            panic!("stretched: {:?}", inst.stretch);
        };
        assert!(ratio > 1.0, "dragged out lengthens: {ratio}");
        assert_eq!(inst.start_beat, 1.0, "the start stays");
        let after = inst.length_beats(&app.sample_library, &app.played_map());
        assert!(after > before, "{after} vs {before}");
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one step");
        app.undo();
        let inst = &app.tracks[2].sample_instances[0];
        assert_eq!(inst.stretch, crate::clip_mix::ClipStretch::Off);
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn dragging_the_edge_still_crops() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let (lane, _, x1) = sample_clip_box(&mut app, &ctx);
        let before = app.tracks[2].sample_instances[0].length_beats(
            &app.sample_library,
            &crate::tempo_map::TempoMap::flat(120.0),
        );
        let start = egui::pos2(x1 - 2.0, lane.center().y);
        drag_with(
            &mut app,
            &ctx,
            start,
            start - egui::vec2(30.0, 0.0),
            egui::Modifiers::NONE,
        );
        let inst = &app.tracks[2].sample_instances[0];
        assert_eq!(inst.stretch, crate::clip_mix::ClipStretch::Off);
        assert!(
            inst.length_beats(
                &app.sample_library,
                &crate::tempo_map::TempoMap::flat(120.0)
            ) < before
        );
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_free_edge_is_still_grabbed_from_just_outside() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let (lane, _, x1) = sample_clip_box(&mut app, &ctx);
        let before = app.tracks[2].sample_instances[0].placement.length;
        let (start, end) = (egui::pos2(x1 + 1.0, lane.center().y), x1 - 60.0);
        let none = egui::Modifiers::NONE;
        drag_with(&mut app, &ctx, start, egui::pos2(end, start.y), none);
        assert_ne!(app.tracks[2].sample_instances[0].placement.length, before);
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn the_grip_needs_a_wide_enough_clip() {
    let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 60.0));
    let clip = |w: f32| egui::Rect::from_min_size(egui::pos2(50.0, 5.0), egui::vec2(w, 50.0));
    let min = fade_handles::MIN_GAIN_CLIP_PX;
    assert_eq!(
        stretch_grips::grip_rects(clip(min - 1.0), lane, min),
        [None, None]
    );
    let [left, right] = stretch_grips::grip_rects(clip(min), lane, min);
    assert!(left.is_some() && right.is_some());
    // A clip running off the lane's edge has no grip there.
    let off = egui::Rect::from_min_size(egui::pos2(-20.0, 5.0), egui::vec2(60.0, 50.0));
    let [left, right] = stretch_grips::grip_rects(off, lane, min);
    assert!(left.is_none() && right.is_some());
}

#[test]
fn the_eraser_skips_the_grip() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let (lane, _, x1) = sample_clip_box(&mut app, &ctx);
        let before = placement_count(&app);
        let grip = egui::pos2(x1 - 4.0, lane.bottom() - 4.0);
        right_click_with(&mut app, &ctx, grip, egui::Modifiers::NONE);
        assert_eq!(placement_count(&app), before, "the clip stays");
        assert_eq!(
            app.tracks[2].sample_instances[0].stretch,
            crate::clip_mix::ClipStretch::Off
        );
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_ctrl_click_on_a_second_clip_selects_both() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let spots = placement_centres(&mut app, &ctx);
        select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
        assert_eq!(app.clip_selection.len(), 2);
        assert_eq!(app.clip_selection_resolved().len(), 2);
        assert!(app.renames.clip_rename.target().is_none(), "no rename");
        let _ = std::fs::remove_file(path);
    });
}

/// The box that spans rows 2 and 3 of the populated app, from the empty
/// right of row 2 to the left edge of the Sampler clip in row 3.
fn box_over_rows_two_and_three(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
) -> (egui::Pos2, egui::Pos2) {
    let spots = placement_centres(app, ctx);
    let probe = layout_at(app, ctx, 1200.0);
    let start = empty_lane_pos(&probe, 2);
    // spots[1] is the Sampler clip (beats 1-3, track 2), spots[2] the
    // Recording clip (beats 2-4, track 3): both reach right of the
    // Sampler clip's centre.
    (start, egui::pos2(spots[1].x, spots[2].y))
}

#[test]
fn a_box_from_an_empty_lane_selects_the_clips_it_overlaps_on_every_row() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let (start, end) = box_over_rows_two_and_three(&mut app, &ctx);
        let tracks_before = app.selection.track_ids().to_vec();
        drag_with(&mut app, &ctx, start, end, egui::Modifiers::NONE);
        let mut rows: Vec<usize> = app
            .clip_selection_resolved()
            .iter()
            .map(|(idx, _, _)| *idx)
            .collect();
        rows.sort();
        assert_eq!(
            rows,
            vec![2, 3],
            "the MIDI and automation clips are outside"
        );
        assert_eq!(
            app.selection.track_ids(),
            &tracks_before[..],
            "tracks untouched"
        );
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_box_with_the_selection_modifier_adds_to_the_selection() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let spots = placement_centres(&mut app, &ctx);
        click(&mut app, &ctx, spots[0]);
        assert_eq!(app.clip_selection.len(), 1);
        let (start, end) = box_over_rows_two_and_three(&mut app, &ctx);
        drag_with(&mut app, &ctx, start, end, egui::Modifiers::COMMAND);
        let mut rows: Vec<usize> = app
            .clip_selection_resolved()
            .iter()
            .map(|(idx, _, _)| *idx)
            .collect();
        rows.sort();
        assert_eq!(rows, vec![0, 2, 3]);
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_click_on_an_empty_lane_clears_the_clip_selection_and_steers_the_browser() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let spots = placement_centres(&mut app, &ctx);
        click(&mut app, &ctx, spots[0]);
        assert_eq!(app.clip_selection.len(), 1);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        app.left_tab = crate::ui::LeftTab::Samples;
        click(&mut app, &ctx, empty_lane_pos(&probe, 2));
        assert!(app.clip_selection.is_empty());
        assert_eq!(app.left_tab, crate::ui::LeftTab::Clips);
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_box_starting_below_the_last_track_reaches_up_into_its_clip() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let samples = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("box_below_last_track", 44100, 44100);
        app.create_sample_instance(samples, &path, 1.0);
        app.selection = crate::Selection::None;
        let ctx = crate::fonts::context();
        let spots = placement_centres(&mut app, &ctx);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let start = egui::pos2(
            probe.rows[0].1.right() - 40.0,
            probe.add_slot.bottom() + 100.0,
        );
        drag_with(&mut app, &ctx, start, spots[0], egui::Modifiers::NONE);
        assert_eq!(app.clip_selection.len(), 1);
        assert!(
            !matches!(app.dragging, Some(DragPayload::TrackReorder { .. })),
            "no reorder drag"
        );
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_box_drag_starts_no_track_reorder() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let order = app.track_order();
        let (start, end) = box_over_rows_two_and_three(&mut app, &ctx);
        drag_with(&mut app, &ctx, start, end, egui::Modifiers::NONE);
        assert!(app.dragging.is_none());
        assert_eq!(app.track_order(), order);
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_ctrl_shift_click_selects_every_clip_in_the_box_between_two_clips() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let spots = placement_centres(&mut app, &ctx);
        // spots: the MIDI clip (track 0), the Sampler clip (track 2, beats
        // 1-3), the Recording clip (track 3, beats 2-4), the automation
        // clip (track 4, beats 0-4).
        click(&mut app, &ctx, spots[0]);
        click_with(
            &mut app,
            &ctx,
            spots[2],
            egui::PointerButton::Primary,
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        );
        let tracks: Vec<usize> = app
            .clip_selection_resolved()
            .iter()
            .map(|(idx, _, _)| *idx)
            .collect();
        assert_eq!(tracks.len(), 3, "{tracks:?}");
        assert!(tracks.contains(&0) && tracks.contains(&2) && tracks.contains(&3));
        assert!(
            !tracks.contains(&4),
            "the automation track is outside the box"
        );
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_plain_click_on_another_clip_reduces_the_selection_to_it() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let spots = placement_centres(&mut app, &ctx);
        select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
        assert_eq!(app.clip_selection.len(), 2);
        click(&mut app, &ctx, spots[2]);
        assert_eq!(app.clip_selection.len(), 1);
        assert_eq!(app.selected_clip_instance().map(|(idx, _)| idx), Some(3));
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn delete_removes_every_selected_clip_as_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let spots = placement_centres(&mut app, &ctx);
        select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
        let before = placement_count(&app);
        let depth = app.undo.undo_stack.len();
        frame(&mut app, &ctx, key(egui::Key::Delete));
        assert_eq!(placement_count(&app), before - 2);
        assert!(app.clip_selection.is_empty());
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
        app.undo();
        assert_eq!(placement_count(&app), before);
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_box_select_with_nothing_loaded_selects_and_delete_removes_the_clips() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        app.loaded_clip = None;
        app.clip_selection.clear();
        let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
        app.box_select_clips(&ids, false, 0.0, 16.0, false);
        let n = app.clip_selection.len();
        assert!(n >= 2, "the box caught clips");
        assert!(app.loaded_clip.is_none());
        assert_eq!(app.clip_selection_resolved().len(), n);
        assert!(app.selected_clip_instance().is_some(), "focus is live");
        let before = placement_count(&app);
        frame(&mut app, &ctx, key(egui::Key::Delete));
        assert_eq!(placement_count(&app), before - n);
        let _ = std::fs::remove_file(path);
    });
}

use super::freeze_links_and_expanded_rows::{double_click, open_piano_rolls};
use crate::TrackKind;

/// A selected synth track (row 0) whose one clip is pinned `len` beats long, in a laid-out
/// app.
fn synth_with_clip(len: f32) -> (SlimphonicApp, egui::Context, TracksLayoutProbe) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    place_closed_clip(&mut app, synth);
    app.tracks[synth].midi_instances[0].placement.length =
        crate::clip_placement::PlacementLength::Pinned(len);
    app.select_track(synth);
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    (app, ctx, probe)
}

/// The room between a bar line and the "+" button: the item spacing.
const GAP: f32 = 8.0;

fn add_button_of(ctx: &egui::Context, app: &SlimphonicApp, row: usize) -> Option<egui::Rect> {
    let id = lane_add_probe_id(app.tracks[row].id);
    ctx.data(|d| d.get_temp::<egui::Rect>(id))
}

#[test]
fn a_lane_that_takes_clips_draws_a_plus_at_the_first_bar_line_after_its_last_clip() {
    let (app, ctx, probe) = synth_with_clip(6.0);
    let plus = add_button_of(&ctx, &app, 0).expect("the synth lane has a + button");
    let bar_three = lane_point(&view_of(&app), &probe, 0, 8.0).x;
    assert!(
        (plus.left() - bar_three - GAP).abs() < 2.0,
        "{plus:?} vs {bar_three}"
    );
    assert_eq!(plus.width(), plus.height(), "a square");

    // A clip ending exactly on a bar line leaves the button on that line.
    let (app, ctx, probe) = synth_with_clip(8.0);
    let plus = add_button_of(&ctx, &app, 0).unwrap();
    let line = lane_point(&view_of(&app), &probe, 0, 8.0).x;
    assert!((plus.left() - line - GAP).abs() < 2.0);

    // An empty lane has it at the lane's start.
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    app.select_track(synth);
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let plus = add_button_of(&ctx, &app, 0).unwrap();
    let start = lane_point(&view_of(&app), &probe, 0, 0.0).x;
    assert!((plus.left() - start - GAP).abs() < 2.0);
}

#[test]
fn the_plus_makes_the_clip_a_double_click_on_empty_lane_makes_with_the_same_undo_step() {
    let (mut by_plus, ctx, _) = synth_with_clip(6.0);
    let plus = add_button_of(&ctx, &by_plus, 0).unwrap();
    let (mut by_double, ctx2, _) = synth_with_clip(6.0);
    let beside = add_button_of(&ctx2, &by_double, 0).unwrap();
    let steps = by_plus.undo.undo_stack.len();
    click(&mut by_plus, &ctx, plus.center());
    // Just right of the button, on the same bar.
    double_click(
        &mut by_double,
        &ctx2,
        beside.right_center() + egui::vec2(8.0, 0.0),
    );
    for app in [&by_plus, &by_double] {
        assert_eq!(app.tracks[0].midi_instances.len(), 2);
        assert_eq!(app.tracks[0].midi_instances[1].start_beat, 8.0);
        assert_eq!(
            open_piano_rolls(app).len(),
            1,
            "the new clip's editor opened"
        );
    }
    assert_eq!(
        by_plus.undo.undo_stack.len(),
        by_double.undo.undo_stack.len()
    );
    assert!(by_plus.undo.undo_stack.len() > steps);
}

#[test]
fn an_automation_lane_has_the_plus_and_it_starts_what_a_double_click_starts() {
    let build = || {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let lane = app.add_automation_track();
        let clip = app.create_generated_automation_clip(Default::default());
        app.create_automation_instance(lane, clip, 0.0);
        app.select_track(lane);
        let ctx = crate::fonts::context();
        layout_at(&mut app, &ctx, 1200.0);
        (app, ctx)
    };
    let (mut by_plus, ctx) = build();
    let plus = add_button_of(&ctx, &by_plus, 0).expect("the automation lane has a + button");
    let (mut by_double, ctx2) = build();
    let beside = add_button_of(&ctx2, &by_double, 0).unwrap();
    assert!(plus.left() > 0.0);
    click(&mut by_plus, &ctx, plus.center());
    double_click(
        &mut by_double,
        &ctx2,
        beside.right_center() + egui::vec2(8.0, 0.0),
    );
    for app in [&by_plus, &by_double] {
        assert_eq!(app.automation_library.len(), 2, "a clip was made");
        assert_eq!(app.tracks[0].automation_instances.len(), 2);
    }
    let starts = |app: &SlimphonicApp| {
        app.tracks[0]
            .automation_instances
            .iter()
            .map(|c| c.start_beat)
            .collect::<Vec<_>>()
    };
    assert_eq!(starts(&by_plus), starts(&by_double));
    assert_eq!(
        by_plus.undo.undo_stack.len(),
        by_double.undo.undo_stack.len()
    );
}

#[test]
fn no_plus_on_sample_lanes_frozen_lanes_or_a_track_that_cannot_play_a_clip() {
    let (mut app, path) = populated_app();
    let order: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
    for &id in &order {
        let mods = crate::track_selection::ClickMods::Toggle;
        app.selection = app.selection.click(id, mods, &order);
    }
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    for (row, track) in app.tracks.iter().enumerate() {
        let plus = add_button_of(&ctx, &app, row);
        match track.kind {
            TrackKind::Sample | TrackKind::Recording => assert!(plus.is_none(), "row {row}"),
            TrackKind::Automation => assert!(plus.is_some(), "row {row}"),
            _ => {}
        }
    }
    // The Tempo Track's row has no track to carry one.
    if let Some(tempo) = probe.tempo_row {
        let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
        for id in ids {
            let rect = ctx.data(|d| {
                d.get_temp::<egui::Rect>(super::super::lane_gestures::lane_add_probe_id(id))
            });
            assert!(rect.is_none_or(|r| !tempo.intersects(r)));
        }
    }
    let _ = std::fs::remove_file(path);

    // An instrument track with no instrument could not sound a clip: nothing to add.
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.add_empty_instrument_track();
    // A context of its own: the probe lives in it, keyed by track id.
    let ctx = crate::fonts::context();
    layout_at(&mut app, &ctx, 1200.0);
    assert!(add_button_of(&ctx, &app, 0).is_none());

    // A frozen lane takes no gestures, so it draws no button either.
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.add_track(InstrumentKind::TriadicSynth);
    app.tracks[0].frozen = Some(super::clip_selection_and_rename::frozen_at(
        crate::audio::TapPoint::Dry,
    ));
    let ctx = crate::fonts::context();
    layout_at(&mut app, &ctx, 1200.0);
    assert!(add_button_of(&ctx, &app, 0).is_none());
}

fn texts_of(shape: &egui::Shape, out: &mut Vec<(String, egui::FontId)>) {
    match shape {
        egui::Shape::Text(text) => {
            let font = text.galley.job.sections[0].format.font_id.clone();
            out.push((text.galley.text().to_string(), font));
        }
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| texts_of(s, out)),
        _ => {}
    }
}

fn drawn_texts(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<(String, egui::FontId)> {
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
    let mut out = Vec::new();
    output
        .shapes
        .iter()
        .for_each(|s| texts_of(&s.shape, &mut out));
    out
}

/// The clip painter's one mesh is the fill of a clip seen in part: a lane of plain boxes
/// emits none, a lane where a clip overlaps another emits one.
#[test]
fn a_lane_emits_a_mesh_only_where_a_clip_is_seen_in_part() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let meshes = |app: &mut SlimphonicApp| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let output = crate::headless_frame::run_frame(&ctx, input, |ui| {
                app.draw_central_panel(ui);
            });
            super::flat_shapes(&output.shapes)
                .iter()
                .filter(|s| matches!(s, egui::Shape::Mesh(_)))
                .count()
        };
        meshes(&mut app);
        assert_eq!(meshes(&mut app), 0, "plain lanes");
        app.create_sample_instance(2, &path, 2.0).expect("placed");
        meshes(&mut app);
        assert!(meshes(&mut app) >= 1, "a handover");
        let _ = std::fs::remove_file(path);
    });
}

/// A click and the press that starts a drag belong to the clip drawn at the point: above a
/// handover's curve the clip below, under it the clip above.
#[test]
fn a_click_belongs_to_the_clip_drawn_there() {
    crate::settings::with_temp_config_home(|| {
        // (case, beat, height, upper clip runs past its sample, stub added, drawn clip's place)
        let cases = [
            ("above the curve", 2.25, 0.12, false, false, 0),
            ("the lane's top edge", 2.25, 0.0, false, false, 0),
            ("below the curve", 2.25, 0.9, false, false, 1),
            ("a bare tail", 4.5, 0.5, true, false, 1),
            ("a waiting stub", 7.0, 0.5, false, true, 2),
        ];
        for (case, beat, height, tail, stub, drawn) in cases {
            // A stub is picked, never moved.
            for drag in [false, true].into_iter().filter(|d| !(*d && stub)) {
                let (mut app, path) = populated_app();
                app.create_sample_instance(2, &path, 2.0).expect("placed");
                let clips = &mut app.tracks[2].sample_instances;
                if tail {
                    clips[1].placement.length = crate::clip_placement::PlacementLength::Pinned(3.0);
                }
                if stub {
                    let mut missing = clips[0].clone();
                    (missing.id, missing.sample_id, missing.placement.start_beat) =
                        (9_999, 9_999, 6.0);
                    clips.push(missing);
                }
                // Zoomed in, so the handover's handles are far from the pressed points.
                app.tracks_view.tracks_visible_bars = 2.0;
                let ctx = crate::fonts::context();
                let lane = layout_at(&mut app, &ctx, 1200.0).rows[2].1;
                let x = view_of(&app).beat_to_x(lane, beat);
                let pos = egui::pos2(x, lane.top() + height * lane.height());
                let starts = |app: &SlimphonicApp| -> Vec<_> {
                    (app.tracks[2].sample_instances.iter())
                        .map(|c| (c.id, c.start_beat))
                        .collect()
                };
                let before = starts(&app);
                let hit: Vec<u64> = if drag {
                    // A whole beat to the right (the dragged clip also comes to the top).
                    let end = pos + egui::vec2(125.0, 0.0);
                    drag_with(&mut app, &ctx, pos, end, egui::Modifiers::NONE);
                    let after = starts(&app);
                    (before.iter().filter(|b| !after.contains(b)))
                        .map(|b| b.0)
                        .collect()
                } else {
                    click(&mut app, &ctx, pos);
                    let picked = app.clip_selection_resolved();
                    picked.iter().map(|(_, s, _)| s.instance_id).collect()
                };
                assert_eq!(hit, [before[drawn].0], "{case}, drag {drag}");
                let _ = std::fs::remove_file(path);
            }
        }
    });
}

/// Track 2 of the populated app with a second clip placed at `second`, zoomed in to 125 px a
/// beat, its fades manual at `fades` seconds if given: the context, the lane, the clips.
fn two_clips(
    app: &mut SlimphonicApp,
    path: &std::path::Path,
    second: f32,
    fades: Option<f32>,
) -> (
    egui::Context,
    egui::Rect,
    Vec<crate::clip_mix::ResolvedClip>,
) {
    app.create_sample_instance(2, path, second).expect("placed");
    app.tracks_view.tracks_visible_bars = 2.0;
    let ctx = crate::fonts::context();
    let lane = layout_at(app, &ctx, 1200.0).rows[2].1;
    app.tracks[2].sample_instances[1].fade_in.manual_secs = fades;
    app.tracks[2].sample_instances[1].fade_out.manual_secs = fades;
    let resolved = crate::clip_mix::resolve_track(
        &app.tracks[2].sample_instances,
        &app.sample_library,
        &app.played_map(),
        crate::clip_mix::FALLBACK_RATE,
        app.declick_clip_edges,
    );
    (ctx, lane, resolved)
}

#[test]
fn a_fade_line_runs_corner_to_corner_in_the_track_colour_or_white() {
    crate::settings::with_temp_config_home(|| {
        // (case, where the second clip sits, fade seconds, the selected clip)
        for (case, second, fade, selected) in [
            ("lone", 4.0, 0.5, None),
            ("lone, selected", 4.0, 0.5, Some(1)),
            ("shallow, the upper selected", 2.0, 0.5, Some(1)),
            ("shallow, the lower selected", 2.0, 0.5, Some(0)),
            ("steep", 2.0, 0.04, None),
            ("fully bent", 2.0, 0.5, None),
        ] {
            let (mut app, path) = populated_app();
            let (ctx, lane, resolved) = two_clips(&mut app, &path, second, Some(fade));
            let flat = (case == "fully bent").then_some(-1.0);
            app.tracks[2].sample_instances[1].fade_in.tension = flat;
            if let Some(i) = selected {
                let clip = crate::app_clips::SelectedClipInstance::on_track(
                    app.tracks[2].id,
                    crate::ClipKind::Sample,
                    resolved[i].id,
                );
                app.clip_selection.replace(vec![clip]);
            }
            let colour = track_color(&app.tracks[2]);
            let start = view_of(&app).beat_to_x(lane, second);
            let rect = super::super::clip_box(lane, start, start + 1.0);
            let shapes = crate::ui::tracks::tempo_row_tests::full_frame(&mut app, &ctx).shapes;
            // A selected clip's box is stroked whole, or where it meets another in border lines.
            let white = crate::theme::palette().selection_stroke;
            let boxed = (shapes.iter())
                .any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.stroke.color == white));
            assert_eq!(boxed, selected.is_some() && second == 4.0, "{case}");
            // The fade-in's lines and what each is cut to, this clip's (the lower on screen) first.
            let mut lines: Vec<_> = (shapes.iter())
                .filter_map(|s| match &s.shape {
                    egui::Shape::Path(p) => Some((p, s.clip_rect)),
                    _ => None,
                })
                // A gap's line starts and ends on the border or past it, where it is cut.
                // (The upper clip's starts where its edge leaves the bottom border.)
                .filter(|(p, _)| (-2.5..90.0).contains(&(p.points[0].x - start)))
                .filter(|(p, _)| p.points[0].y > rect.bottom() - 2.0)
                .filter(|(p, _)| p.points[p.points.len() - 1].y < rect.top() + 2.0)
                .collect();
            // The point a quarter up the fade, or three quarters where its foot is flat.
            let x = start + fade * if flat.is_some() { 187.5 } else { 62.5 };
            let at = |p: &egui::epaint::PathShape| {
                let off = |q: &&egui::Pos2| (q.x - x).abs();
                *(p.points.iter())
                    .min_by(|a, b| off(a).total_cmp(&off(b)))
                    .unwrap()
            };
            lines.sort_by(|a, b| at(b.0).y.total_cmp(&at(a.0).y));
            assert_eq!(lines.len(), if second == 4.0 { 1 } else { 2 }, "{case}");
            let tones = [colour, crate::theme::palette().selection_stroke]
                .map(egui::epaint::ColorMode::Solid);
            for ((line, _), clip) in lines.iter().zip([1, 0]) {
                let want = &tones[usize::from(selected == Some(clip))];
                assert_eq!(&line.stroke.color, want, "{case}");
            }
            if let [(own, cut), (under, under_cut)] = lines[..] {
                assert!([cut, under_cut].map(|c| c.y_range()) == [rect.y_range(); 2]);
                // A bent curve's flat foot closes the gap; its steep part is measured instead.
                assert!(flat.is_none() || rect.bottom() - under.points[12].y < 0.1);
                // 3 px apart across the curve at any slope: 2 px of clear lane.
                let lower = [((), under.points.clone())];
                let near =
                    |grab| crate::ui::widgets::nearest_envelope(&lower, at(own), grab).is_some();
                assert!(near(3.1) && !near(2.9), "{case}");
            } else {
                assert_eq!(lines[0].0.points[0], rect.left_bottom(), "{case}");
            }
            let _ = std::fs::remove_file(path);
        }
    });
}

#[test]
fn a_border_side_has_the_dots_of_a_free_side_but_no_grip() {
    use super::super::fade_handles::{FadeHandles, HandlePlace};
    crate::settings::with_temp_config_home(|| {
        // (case, where the second clip sits, side: 0 fade-in / 1 fade-out, is it a border)
        let cases = [
            ("a handover's side", 2.0, 0, true),
            ("the free side of the same clip", 2.0, 1, false),
            ("a manual fade over an identical take", 1.0, 0, true),
        ];
        for (case, second, side, border) in cases {
            let (mut app, path) = populated_app();
            let (ctx, lane, resolved) = two_clips(&mut app, &path, second, Some(0.25));
            let (view, up) = (view_of(&app), &resolved[1]);
            let rect = super::super::clip_box(lane, 0.0, 1.0);
            let selected = [(crate::ClipKind::Sample, up.id)];
            let place = HandlePlace::Lane { borders: true };
            let handles = FadeHandles::build(view, lane, &resolved, &selected, None, true, place);
            let clip = handles.clips.iter().find(|c| c.id == up.id).expect("built");
            let s = &clip.sides[side];
            assert!(s.length_handle().is_some(), "{case}");
            assert!(s.circle().is_some(), "{case}");
            assert_eq!(clip.grips[side].is_some(), !border, "{case}");
            if border {
                // Above the curve is the lower clip's region, yet the border is the handle.
                let level = curve::clip_fade_shape(0.25, up.fade_in_tension);
                let x = view.beat_to_x(lane, (up.start_beat + up.fade_in_beats / 4.0) as f32);
                let pos = egui::pos2(x, rect.bottom() - level * rect.height() - 3.0);
                let hit =
                    FadeHandles::build(view, lane, &resolved, &[], Some(pos), true, place).hit(pos);
                assert!(
                    matches!(hit, Some(InstanceHit::FadeInTension(id)) if id == up.id),
                    "{case}: {hit:?}"
                );
                // A drag from there bends the curve, as one undo step.
                let tension =
                    |app: &SlimphonicApp| app.tracks[2].sample_instances[1].fade_in.tension;
                let before = tension(&app);
                let down = pos + egui::vec2(0.0, 20.0);
                drag_with(&mut app, &ctx, pos, down, egui::Modifiers::NONE);
                assert!(
                    tension(&app).is_some_and(|t| t < up.fade_in_tension),
                    "{case}"
                );
                app.undo();
                assert_eq!(tension(&app), before, "{case}: one undo step");
            }
            let _ = std::fs::remove_file(path);
        }
    });
}

#[test]
fn a_handle_under_another_clips_body_is_not_hit() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        // The lower clip's fade-out dot, at beat 2.75, lies under the upper clip.
        app.tracks[2].sample_instances[0].fade_out.manual_secs = Some(0.125);
        let (ctx, lane, resolved) = two_clips(&mut app, &path, 2.0, None);
        let pos = egui::pos2(view_of(&app).beat_to_x(lane, 2.75), lane.top() + 4.0);
        let (low, up) = (resolved[0].id, resolved[1].id);
        drag_with(
            &mut app,
            &ctx,
            pos,
            pos + egui::vec2(125.0, 0.0),
            egui::Modifiers::NONE,
        );
        let clips = &app.tracks[2].sample_instances;
        let of = |id| clips.iter().find(|c| c.id == id).expect("kept");
        assert_eq!(of(low).fade_out.manual_secs, Some(0.125), "no fade drag");
        assert!(of(up).start_beat > 2.0, "the upper clip moved");
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn the_lane_plus_glyph_has_the_font_of_the_add_track_label() {
    let (mut app, ctx, _) = synth_with_clip(6.0);
    let texts = drawn_texts(&mut app, &ctx);
    let font_of = |label: &str| {
        texts
            .iter()
            .find(|(t, _)| t == label)
            .unwrap_or_else(|| panic!("{label} drawn"))
            .1
            .clone()
    };
    assert_eq!(font_of("+"), font_of(ADD_TRACK_LABEL));
    let plus = add_button_of(&ctx, &app, 0).unwrap();
    assert!(
        plus.height() >= font_of("+").size,
        "the square fits the glyph"
    );
}

#[test]
fn an_unselected_lane_has_no_plus_but_a_double_click_still_places_a_clip() {
    let (mut app, ctx, probe) = synth_with_clip(6.0);
    app.selection = crate::Selection::None;
    ctx.data_mut(|d| d.remove::<egui::Rect>(lane_add_probe_id(app.tracks[0].id)));
    layout_at(&mut app, &ctx, 1200.0);
    assert!(
        add_button_of(&ctx, &app, 0).is_none(),
        "no + while unselected"
    );
    let empty = lane_point(&view_of(&app), &probe, 0, 9.0);
    double_click(&mut app, &ctx, empty);
    assert_eq!(app.tracks[0].midi_instances.len(), 2);
}

#[test]
fn every_selected_track_shows_its_plus() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let b = app.add_track(InstrumentKind::TriadicSynth);
    let c = app.add_track(InstrumentKind::TriadicSynth);
    app.select_track(a);
    let order: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
    app.selection = app.selection.click(
        app.tracks[b].id,
        crate::track_selection::ClickMods::Toggle,
        &order,
    );
    let ctx = crate::fonts::context();
    layout_at(&mut app, &ctx, 1200.0);
    assert!(add_button_of(&ctx, &app, a).is_some());
    assert!(add_button_of(&ctx, &app, b).is_some());
    assert!(add_button_of(&ctx, &app, c).is_none());
}

/// Scrolls the timeline so the first row's "+" button has `into` of its width left of the
/// lane's left edge, and returns its rect, the lane's and the app.
fn scrolled_plus(into: f32) -> (SlimphonicApp, egui::Context, egui::Rect, egui::Rect) {
    let (mut app, ctx, probe) = synth_with_clip(6.0);
    let lane = probe.rows[0].1;
    let plus = add_button_of(&ctx, &app, 0).unwrap();
    let per_px = app.tracks_view.tracks_visible_bars * app.bar_beats() / lane.width();
    let shift = plus.left() - lane.left() + into * plus.width();
    app.tracks_view.tracks_scroll_beats += shift * per_px;
    layout_at(&mut app, &ctx, 1200.0);
    ctx.data_mut(|d| {
        d.remove::<egui::Rect>(super::super::lane_gestures::lane_add_probe_id(
            app.tracks[0].id,
        ))
    });
    layout_at(&mut app, &ctx, 1200.0);
    let plus = add_button_of(&ctx, &app, 0);
    (app, ctx, plus.unwrap_or(egui::Rect::NOTHING), lane)
}

#[test]
fn a_plus_half_past_the_lane_edge_is_drawn_clipped_and_its_visible_half_clicks() {
    let (mut app, ctx, plus, lane) = scrolled_plus(0.5);
    assert!(
        plus.left() < lane.left() && plus.right() > lane.left(),
        "{plus:?} {lane:?}"
    );
    let before = app.tracks[0].midi_instances.len();
    let visible = egui::pos2(lane.left() + 2.0, lane.center().y);
    click(&mut app, &ctx, visible);
    assert_eq!(
        app.tracks[0].midi_instances.len(),
        before + 1,
        "the visible half clicked"
    );
}

#[test]
fn a_plus_wholly_past_the_lane_edge_is_not_drawn_and_takes_no_click() {
    let (mut app, ctx, plus, lane) = scrolled_plus(1.5);
    assert!(plus == egui::Rect::NOTHING, "{plus:?} {lane:?}");
    let before = app.tracks[0].midi_instances.len();
    click(
        &mut app,
        &ctx,
        egui::pos2(lane.left() + 2.0, lane.center().y),
    );
    assert_eq!(app.tracks[0].midi_instances.len(), before);
}

#[test]
fn playing_never_asks_for_now_and_a_stopped_idle_app_with_a_plugin_asks_for_a_second() {
    // A bare app: a populated one is kept at "now" by its clips' worker replies, the editor
    // focus retry and egui carrying a slow debug frame's due repaint over.
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let track = app.add_track(crate::InstrumentKind::Bus);
        let path = crate::plugin_library::bundled_clap("slimphonic_reverb", "reverb.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled plugin scans")
            .remove(0);
        let handle = app.tracks[track].track.clone();
        app.add_effect_to_chain(
            &handle.effects,
            &crate::AnyPluginInfo::from_arc(std::sync::Arc::new(info)),
        );
        let root = egui::ViewportId::ROOT;
        let mut time = 0.0;
        // Twelve frames `step` apart; the stopped ones outlast the Master chart's window.
        let mut asked = |app: &mut SlimphonicApp, playing: bool, step: f64| {
            app.playing = playing;
            let out = (0..12).map(|_| {
                time += step;
                crate::app_busy_tests::frame_on(app, &ctx, root, Some(time), vec![], |_| {})
            });
            out.last().unwrap().viewport_output[&root].repaint_delay
        };
        let playing = asked(&mut app, true, 0.017);
        assert!(!playing.is_zero(), "asked for now");
        assert!(
            playing <= std::time::Duration::from_millis(36),
            "{playing:?}"
        );
        let stopped = asked(&mut app, false, 0.5);
        // The MIDI port poll's 1 s (`midi::POLL_SECS_IDLE`) less egui's predicted frame is
        // the shortest ask left.
        assert!(
            stopped >= std::time::Duration::from_millis(950),
            "{stopped:?}"
        );
    });
}

/// A silent clip leaves no name on the lane and a press on its edge trims nothing (neither hit
/// nor grabbed); the same clip playing is drawn and trimmed.
#[test]
fn a_silent_clip_is_not_drawn_hit_or_grabbed_on_the_lane() {
    crate::settings::with_temp_config_home(|| {
        for plays in [true, false] {
            let (mut app, path) = populated_app();
            app.tracks[2].sample_instances[0].plays = plays;
            let ctx = crate::fonts::context();
            let lane = layout_at(&mut app, &ctx, 1200.0).rows[2].1;
            let placed = app.tracks[2].sample_instances[0].placement;
            let left = view_of(&app).beat_to_x(lane, placed.start_beat);
            let shapes = super::clip_selection_and_rename::shapes_of(&mut app, &ctx);
            let near = |s: &egui::Shape| {
                matches!(s, egui::Shape::Text(t) if lane.y_range().contains(t.pos.y)
                    && (t.pos.x - left).abs() < 20.0)
            };
            assert_eq!(shapes.iter().any(near), plays, "name drawn, plays {plays}");
            let edge = egui::pos2(left + 1.5, lane.center().y);
            let to = edge + egui::vec2(40.0, 0.0);
            drag_with(&mut app, &ctx, edge, to, egui::Modifiers::NONE);
            let unmoved = app.tracks[2].sample_instances[0].placement == placed;
            assert_eq!(unmoved, !plays);
            let _ = std::fs::remove_file(path);
        }
    });
}

use crate::ui::widgets::EditTool;

/// The lit grip (two slanted lines, 2 px): the light line segments among `shapes`.
fn light_lines(shapes: Vec<egui::Shape>) -> Vec<[egui::Pos2; 2]> {
    let light = crate::theme::palette().selection_stroke;
    (shapes.into_iter())
        .filter_map(|s| match s {
            egui::Shape::LineSegment { points, stroke }
                if stroke.width == 2.0 && stroke.color == light =>
            {
                Some(points)
            }
            _ => None,
        })
        .collect()
}

/// The lit crop edge: the light outlines (a box's own outline drawn again, clipped to the edge)
/// among `shapes`.
fn light_outlines(shapes: &[egui::Shape]) -> Vec<egui::epaint::RectShape> {
    let light = crate::theme::palette().selection_stroke;
    (shapes.iter())
        .filter_map(|s| match s {
            egui::Shape::Rect(r) if r.stroke.color == light && r.fill.a() == 0 => Some(r.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_edge_a_press_would_grab_lights_a_short_line_inside_the_clip_and_the_grip_lights_alone() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        // A MIDI, a sample and an automation clip: the span index in track order, and its row.
        for (span, row) in [(0, 0), (1, 2), (3, 4)] {
            let lane = layout_at(&mut app, &ctx, 1200.0).rows[row].1;
            let (left, right, y) = placement_spans(&mut app, &ctx)[span];
            let hover = |app: &mut SlimphonicApp, x: f32, y: f32| {
                frame(app, &ctx, vec![egui::Event::PointerMoved(egui::pos2(x, y))]);
                let shapes = super::clip_selection_and_rename::shapes_of(app, &ctx);
                light_outlines(&shapes)
            };
            assert!(
                hover(&mut app, (left + right) / 2.0, y).is_empty(),
                "{row}: body"
            );
            // The clip's own outline again in the light colour, same rect, radius and stroke
            // kind (so the same pixels at any scale; the clip to the edge is the painter's).
            let outline = super::super::automation_lane::clip_box(lane, left, right);
            let [r] = &hover(&mut app, right - 1.5, y)[..] else {
                panic!("row {row}: one light outline on the edge");
            };
            assert_eq!(
                (r.rect, r.corner_radius, r.stroke.width, r.stroke_kind),
                (
                    outline,
                    2.0.into(),
                    crate::theme::BORDER_WIDTH,
                    egui::StrokeKind::Inside
                ),
                "row {row}"
            );
            app.tracks_view.tool = EditTool::Cut;
            assert!(
                hover(&mut app, right - 1.5, y).is_empty(),
                "row {row}: no crop edge under Cut"
            );
            app.tracks_view.tool = EditTool::Edit;
            // A drag from `from` by `by`; the lines painted before its release. One frame in
            // Edit first: Cut's overlay takes no press then.
            let drag_lit = |app: &mut SlimphonicApp, from: egui::Pos2, by: egui::Vec2| {
                hover(app, from.x, from.y);
                drag_with(app, &ctx, from, from + by, egui::Modifiers::NONE)
            };
            let lit = drag_lit(&mut app, egui::pos2(right - 1.5, y), egui::vec2(-40.0, 0.0));
            let edge = light_outlines(&lit);
            assert_eq!(edge.len(), 1, "row {row}: the edge stays lit while dragged");
            if row == 2 {
                // Off the clip upwards, its grip still lit.
                let right = placement_spans(&mut app, &ctx)[span].1;
                let grip = egui::pos2(right - 4.0, lane.bottom() - 4.0);
                let lit = drag_lit(&mut app, grip, egui::vec2(30.0, -150.0));
                let lit = light_lines(lit);
                let slanted = lit.iter().all(|[a, b]| a.x != b.x);
                assert!(
                    lit.len() == 2 && slanted,
                    "the grip alone, lit while dragged"
                );
            }
        }
        let _ = std::fs::remove_file(path);
    });
}
