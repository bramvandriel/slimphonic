use super::*;

fn lost_glyph_rect(ctx: &egui::Context, id: u64) -> Option<egui::Rect> {
    ctx.data(|d| d.get_temp(egui::Id::new(("lost_targets_glyph_probe", id))))
}

#[test]
fn the_lost_targets_glyph_shows_only_on_a_standard_row_with_lost_targets() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let auto = app
        .tracks
        .iter()
        .position(|t| t.kind == crate::TrackKind::Automation)
        .unwrap();
    let id = app.tracks[auto].id;
    frame(&mut app, &ctx, vec![]);
    assert!(
        lost_glyph_rect(&ctx, id).is_none(),
        "nothing lost, no glyph"
    );

    app.tracks[auto].automation_targets = vec![crate::AutomationTarget {
        saved: crate::project::SavedTarget {
            target: crate::project::AutomationTargetData::MasterEffect {
                slot_id: 5,
                plugin: "clap:some.delay".to_string(),
                parameter: 2,
            },
            name: "Bus — Delay — Time".to_string(),
        },
        id: None,
    }];
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![]);
    assert!(lost_glyph_rect(&ctx, id).is_some(), "lost targets show it");

    // Removing the waiting target from the popup takes the glyph with it.
    let waiting = app.tracks[auto].automation_targets.clone();
    app.apply_automation_targets_edit(
        id,
        crate::ui::automation_targets_ui::AutomationTargetsAction::Remove(0),
    );
    let ctx = crate::fonts::context();
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![]);
    assert!(
        lost_glyph_rect(&ctx, id).is_none(),
        "nothing waits, no glyph"
    );
    app.tracks[auto].automation_targets = waiting;
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![]);

    let ctx = crate::fonts::context();
    app.tracks[auto].height.state = crate::track_layout::HeightState::Collapsed;
    app.refresh_track_layout();
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![]);
    assert!(
        lost_glyph_rect(&ctx, id).is_none(),
        "a Collapsed row has no header"
    );
    std::fs::remove_file(path).ok();
}

/// Clicks the first placed clip's body, selecting it.
fn select_some_placement(app: &mut SlimphonicApp, ctx: &egui::Context) {
    let centre = placement_centres(app, ctx)[0];
    click(app, ctx, centre);
    assert!(
        app.selected_clip_instance().is_some(),
        "the click selected a placement"
    );
}

/// Clicks the centre of each listed track's drawn row and returns the
/// tracks (by index) each click selected.
fn selected_by_clicking_rows(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    indices: &[usize],
) -> Vec<Vec<u64>> {
    let (probe, _) = both_panes(app, ctx);
    let centres: Vec<egui::Pos2> = indices.iter().map(|&i| probe.rows[i].0.center()).collect();
    centres
        .into_iter()
        .map(|pos| {
            click(app, ctx, pos);
            app.tracks
                .iter()
                .filter(|t| app.selection.contains(t.id))
                .map(|t| t.id)
                .collect()
        })
        .collect()
}

#[test]
fn a_click_on_a_collapsed_line_selects_it_not_the_collapsed_line_below() {
    use crate::track_layout::HeightState;
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    app.tracks[3].height.state = HeightState::Collapsed;
    app.tracks[4].height.state = HeightState::Collapsed;
    app.refresh_track_layout();
    let picked = selected_by_clicking_rows(&mut app, &ctx, &[3, 4]);
    assert_eq!(picked[0], vec![app.tracks[3].id]);
    assert_eq!(picked[1], vec![app.tracks[4].id]);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_click_on_a_folded_groups_member_lines_selects_that_member() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let ids = [app.tracks[1].id, app.tracks[2].id];
    let group = app.group_tracks(&ids).expect("two top-level tracks group");
    let group_at = app.tracks.iter().position(|t| t.id == group).unwrap();
    app.tracks[group_at].folded = true;
    app.refresh_track_layout();
    let picked = selected_by_clicking_rows(&mut app, &ctx, &[group_at + 1, group_at + 2]);
    assert_eq!(picked[0], vec![app.tracks[group_at + 1].id]);
    assert_eq!(picked[1], vec![app.tracks[group_at + 2].id]);
    let _ = std::fs::remove_file(path);
}

/// With every track at Standard, rows sit at today's fixed pitch
/// (38 px rows, 1.5 px apart, the first just below the ruler), and
/// each track's Mixer strip has exactly its Tracks-pane row's y range.
#[test]
fn tracks_and_mixer_rows_line_up_at_the_standard_pitch() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let (probe, mixer) = both_panes(&mut app, &ctx);
    assert_eq!(probe.rows.len(), app.tracks.len());
    assert_eq!(mixer.len(), app.tracks.len());
    let first = probe.rows[0].0.top();
    // The scroll area starts on a whole pixel, so the gap is 1.5 px rounded up.
    assert_eq!(
        first,
        (probe.ruler.bottom() + 1.5).round(),
        "the first row below the ruler"
    );
    for (i, ((row, lane), (id, strip))) in probe.rows.iter().zip(&mixer).enumerate() {
        assert_eq!(*id, app.tracks[i].id);
        assert_eq!(row.top(), first + i as f32 * (38.0 + 1.5), "row {i}'s top");
        assert_eq!(row.height(), 38.0, "row {i}'s height");
        assert_eq!(lane.y_range(), row.y_range(), "row {i}'s lane");
        assert_eq!(strip.y_range(), row.y_range(), "row {i}'s Mixer strip");
    }
    let last = probe.rows.last().unwrap().0;
    assert_eq!(
        probe.add_slot.top(),
        last.bottom() + 1.5,
        "the add row follows"
    );
    let _ = std::fs::remove_file(path);
}

/// With mixed heights (an Expanded track, a Collapsed one, a Hidden
/// one), each track's
/// Tracks-pane row and Mixer strip both sit exactly on its row from the
/// layout pass, and a Hidden track is drawn in neither pane.
#[test]
fn mixed_heights_keep_both_panes_on_the_layouts_rows() {
    use crate::track_layout::HeightState;
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    app.tracks[0].height.state = HeightState::Expanded;
    app.tracks[2].height.state = HeightState::Hidden;
    app.tracks[3].height.state = HeightState::Collapsed;
    app.refresh_track_layout();
    let (probe, mixer) = both_panes(&mut app, &ctx);
    let shown: Vec<usize> = (0..app.tracks.len()).filter(|&i| i != 2).collect();
    assert_eq!(probe.rows.len(), shown.len());
    assert_eq!(mixer.len(), shown.len());
    let first = probe.rows[0].0;
    assert_eq!(first.height(), 2.0 * 38.0, "Expanded: twice Standard");
    for (k, &i) in shown.iter().enumerate() {
        let expected = app
            .tracks_view
            .track_layout
            .row(i)
            .unwrap()
            .rect(first.min, first.width());
        assert_eq!(probe.rows[k].0, expected, "track {i}'s row");
        assert_eq!(mixer[k].0, app.tracks[i].id);
        assert_eq!(
            mixer[k].1.y_range(),
            expected.y_range(),
            "track {i}'s strip"
        );
    }
    assert_eq!(
        probe.add_slot.top(),
        first.top() + app.tracks_view.track_layout.content_height(),
        "the add row follows the stack"
    );
    let _ = std::fs::remove_file(path);
}

/// Only rows on screen are drawn; the stack keeps its full height, so
/// the add row and the scroll range are where they would be with every
/// row drawn.
#[test]
fn only_rows_on_screen_are_drawn() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    for _ in 0..40 {
        app.add_empty_instrument_track();
    }
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    assert!(
        probe.rows.len() < 20,
        "{} of 40 rows drawn in a 700 px window",
        probe.rows.len()
    );
    let first = probe.rows[0].0;
    assert_eq!(first.top(), (probe.ruler.bottom() + 1.5).round());
    assert_eq!(
        app.tracks_view.track_layout.content_height(),
        40.0 * (38.0 + 1.5)
    );
    assert_eq!(
        probe.add_slot.top(),
        first.top() + app.tracks_view.track_layout.content_height()
    );
}

/// Delete and Backspace each remove just the clicked placement (its
/// library clip stays), as one undo step.
#[test]
fn delete_and_backspace_remove_the_selected_placement() {
    for k in [egui::Key::Delete, egui::Key::Backspace] {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        select_some_placement(&mut app, &ctx);
        let (_, sel) = app.selected_clip_instance().unwrap();
        let before = placement_count(&app);
        let libraries = (
            app.midi_library.len(),
            app.sample_library.len(),
            app.automation_library.len(),
        );
        let undo_depth = app.undo.undo_stack.len();
        frame(&mut app, &ctx, key(k));
        assert_eq!(
            placement_count(&app),
            before - 1,
            "{k:?} removes one placement"
        );
        assert!(app.selected_clip_instance().is_none());
        let track = app
            .tracks
            .iter()
            .find(|t| Some(t.id) == sel.track_id())
            .unwrap();
        assert!(
            !track.midi_instances.iter().any(|c| c.id == sel.instance_id)
                && !track
                    .sample_instances
                    .iter()
                    .any(|c| c.id == sel.instance_id)
                && !track
                    .automation_instances
                    .iter()
                    .any(|c| c.id == sel.instance_id),
            "{k:?} removes the selected one"
        );
        assert_eq!(
            libraries,
            (
                app.midi_library.len(),
                app.sample_library.len(),
                app.automation_library.len()
            ),
            "the library clips stay"
        );
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one undo step");
        // Nothing selected any more: a second press is a no-op.
        frame(&mut app, &ctx, key(k));
        assert_eq!(placement_count(&app), before - 1);
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
        let _ = std::fs::remove_file(path);
    }
}

/// A right-click on a placement removes just it, one undo step each;
/// the library clips stay (their menu lives in the Browser).
#[test]
fn right_clicking_a_placement_removes_just_it() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    frame(&mut app, &ctx, Vec::new());
    let libraries = |app: &SlimphonicApp| {
        (
            app.midi_library.len(),
            app.sample_library.len(),
            app.automation_library.len(),
        )
    };
    let before_libraries = libraries(&app);
    let centres = placement_centres(&mut app, &ctx);
    assert_eq!(centres.len(), 4, "one placement of every kind");

    // Presses that hit no placement body remove nothing: empty lane
    // far from any clip, and just outside each end of
    // the first (MIDI) placement, past its edge-grab zone.
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let lane = probe.rows[0].1;
    let clip = &app.tracks[0].midi_instances[0];
    let length = clip.effective_length(&app.midi_library, app.bar_beats());
    let (left, right) = (
        view.beat_to_x(lane, clip.start_beat),
        view.beat_to_x(lane, clip.start_beat + length),
    );
    let y = lane.center().y;
    let misses = [
        egui::pos2(lane.right() - 10.0, y),
        egui::pos2(left - 6.0, y),
        egui::pos2(right + 6.0, y),
    ];
    for pos in misses {
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (count, depth) = (placement_count(&app), app.undo.undo_stack.len());
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(pos), press(true)],
        );
        frame(&mut app, &ctx, vec![press(false)]);
        frame(&mut app, &ctx, Vec::new());
        assert_eq!(placement_count(&app), count, "nothing removed at {pos:?}");
        assert_eq!(app.undo.undo_stack.len(), depth, "no undo step at {pos:?}");
    }
    for pos in centres {
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (count, depth) = (placement_count(&app), app.undo.undo_stack.len());
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(pos), press(true)],
        );
        frame(&mut app, &ctx, vec![press(false)]);
        frame(&mut app, &ctx, Vec::new());
        assert_eq!(
            placement_count(&app),
            count - 1,
            "one at a time, at {pos:?}"
        );
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    }
    assert_eq!(placement_count(&app), 0);
    assert_eq!(libraries(&app), before_libraries, "the library clips stay");
    let _ = std::fs::remove_file(path);
}

/// A right-button drag is the eraser: every placement it crosses goes,
/// one undo step for the whole sweep, the count in the Status bar.
#[test]
fn a_right_drag_sweeps_placements_away_as_one_undo_step() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    frame(&mut app, &ctx, Vec::new());
    let centres = placement_centres(&mut app, &ctx);
    assert_eq!(centres.len(), 4);
    let (before, depth) = (placement_count(&app), app.undo.undo_stack.len());
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    // Press on the MIDI placement, sweep down over the two sample
    // placements, release there.
    frame(
        &mut app,
        &ctx,
        vec![
            egui::Event::PointerMoved(centres[0]),
            press(centres[0], true),
        ],
    );
    frame(&mut app, &ctx, vec![egui::Event::PointerMoved(centres[1])]);
    frame(&mut app, &ctx, vec![egui::Event::PointerMoved(centres[2])]);
    frame(&mut app, &ctx, vec![press(centres[2], false)]);
    frame(&mut app, &ctx, Vec::new());
    assert_eq!(placement_count(&app), before - 3, "three placements swept");
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    assert_eq!(app.status.text(), Some("3 clips removed (Ctrl+Z undoes)"));
    app.undo();
    assert_eq!(
        placement_count(&app),
        before,
        "one undo brings them all back"
    );
    let _ = std::fs::remove_file(path);
}

/// Shift turns a right-click into the other action: with the default
/// scheme (right-click deletes) Shift+right-click opens the placement's
/// menu instead, whose Remove takes the placement and Escape closes.
#[test]
fn shift_right_click_opens_the_placement_menu_instead_of_deleting() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    frame(&mut app, &ctx, Vec::new());
    let centres = placement_centres(&mut app, &ctx);
    let before = placement_count(&app);
    let press = |pos, button, pressed| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::SHIFT,
    };
    let shift_frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            modifiers: egui::Modifiers::SHIFT,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.update_eraser(ctx);
            app.draw_central_panel(ui);
        });
    };
    let secondary = egui::PointerButton::Secondary;
    shift_frame(
        &mut app,
        vec![
            egui::Event::PointerMoved(centres[0]),
            press(centres[0], secondary, true),
        ],
    );
    shift_frame(&mut app, vec![press(centres[0], secondary, false)]);
    shift_frame(&mut app, Vec::new());
    assert_eq!(placement_count(&app), before, "nothing erased");
    let menu = app.dialogs.clip_menu.clone().expect("the menu opened");
    assert_eq!(menu.clip, ClipRef::Midi(app.midi_library[0].id));

    // Escape closes it.
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(app.dialogs.clip_menu.is_none(), "Escape closed the menu");
    // The frame after: egui hit-tests a press against last frame's
    // widgets, and the menu was still drawn on the Escape frame.
    frame(&mut app, &ctx, Vec::new());

    // Again, then its Remove entry (the third, under the menu's top).
    shift_frame(
        &mut app,
        vec![
            egui::Event::PointerMoved(centres[0]),
            press(centres[0], secondary, true),
        ],
    );
    shift_frame(&mut app, vec![press(centres[0], secondary, false)]);
    shift_frame(&mut app, Vec::new());
    assert!(app.dialogs.clip_menu.is_some());
    let menu_rect = ctx
        .memory(|m| m.area_rect(egui::Id::new("placed_clip_menu")))
        .expect("the menu was drawn");
    let remove = egui::pos2(
        menu_rect.left() + 12.0,
        menu_rect.top() + menu_rect.height() * 5.0 / 6.0,
    );
    let primary = egui::PointerButton::Primary;
    let plain = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(remove), plain(remove, true)],
    );
    frame(&mut app, &ctx, vec![plain(remove, false)]);
    frame(&mut app, &ctx, Vec::new());
    assert_eq!(
        placement_count(&app),
        before - 1,
        "Remove took the placement"
    );
    assert!(app.dialogs.clip_menu.is_none());
    let _ = std::fs::remove_file(path);
}

/// Shift+right-click on an Automation lane's empty space opens the lane menu
/// (with the default scheme, plain right-click erases); its "New LFO-macher"
/// places a default LFO-macher there as one undo step, Escape closes it.
#[test]
fn the_automation_lanes_menu_starts_a_new_lfo_macher() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    frame(&mut app, &ctx, Vec::new());
    let clip = *placement_centres(&mut app, &ctx)
        .last()
        .expect("the automation clip");
    let empty = clip + egui::vec2(350.0, 0.0);
    let automation = app
        .tracks
        .iter()
        .position(|t| t.kind == crate::TrackKind::Automation)
        .unwrap();
    let secondary = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::SHIFT,
    };
    let shift_frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            events,
            modifiers: egui::Modifiers::SHIFT,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.update_eraser(ctx);
            app.draw_central_panel(ui);
        });
    };
    let open = |app: &mut SlimphonicApp| {
        shift_frame(
            app,
            vec![egui::Event::PointerMoved(empty), secondary(empty, true)],
        );
        shift_frame(app, vec![secondary(empty, false)]);
        shift_frame(app, Vec::new());
    };
    open(&mut app);
    assert!(app.dialogs.lane_menu.is_some(), "the menu opened");
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(app.dialogs.lane_menu.is_none(), "Escape closed it");
    frame(&mut app, &ctx, Vec::new());

    open(&mut app);
    let rect = ctx
        .memory(|m| m.area_rect(egui::Id::new("automation_lane_menu")))
        .expect("the menu was drawn");
    let entry = rect.center();
    let depth = app.undo.undo_stack.len();
    let plain = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(entry), plain(entry, true)],
    );
    frame(&mut app, &ctx, vec![plain(entry, false)]);
    frame(&mut app, &ctx, Vec::new());
    assert!(app.dialogs.lane_menu.is_none());
    let instances = &app.tracks[automation].automation_instances;
    assert_eq!(instances.len(), 2);
    let made = app
        .automation_library
        .iter()
        .find(|c| c.id == instances[1].clip_id)
        .unwrap();
    assert!(
        made.is_generated() && !made.show_editor,
        "closed, a double-click opens it"
    );
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    let _ = std::fs::remove_file(path);
}

/// What the name-button menu of the track named `name` paints first:
/// right-clicks the name, then returns the texts from the menu's
/// first line up to and including "Change color".
fn name_menu_head(app: &mut SlimphonicApp, name: &str) -> Vec<String> {
    let ctx = crate::fonts::context();
    let texts = painted_texts(app, &ctx, Vec::new());
    let pos = texts
        .iter()
        .find(|(text, _)| text == name)
        .map(|(_, pos)| *pos + egui::vec2(4.0, 4.0))
        .unwrap_or_else(|| panic!("{name}'s name button is drawn"));
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    painted_texts(app, &ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
    painted_texts(app, &ctx, vec![press(false)]);
    let texts: Vec<String> = painted_texts(app, &ctx, Vec::new())
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    let change_color = texts
        .iter()
        .position(|text| text == "Change color")
        .expect("the name-button menu is open");
    // The menu is the top layer, painted last: its first line is the
    // voices line if there is one, else "Change color" itself.
    let first = change_color.saturating_sub(1);
    if texts[first].contains("voice") {
        texts[first..=change_color].to_vec()
    } else {
        texts[change_color..=change_color].to_vec()
    }
}

/// An Instrument track whose plugin implements `clap.voice-info` opens
/// its name-button menu with the voices line (the Sampler: Polyphony
/// 64 of 128 allocated; the Triadic Synth: Voices 8 of 16); a track
/// with no plugin (a Bus) doesn't.
#[test]
fn instrument_menu_opens_with_the_voices_line_only_with_voice_info() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let sampler = app.add_track(InstrumentKind::Sampler);
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let bus = app.add_track(InstrumentKind::Bus);
    if app.tracks[sampler]
        .track
        .with_clap_main_thread(|_| ())
        .is_none()
    {
        eprintln!("skipping: bundled Sampler not loaded");
        return;
    }
    assert_eq!(
        track_voices_line(&app.tracks[sampler]).map(|(label, _)| label),
        Some("voices 64/128".to_string())
    );
    assert_eq!(
        track_voices_line(&app.tracks[synth]).map(|(label, _)| label),
        Some("voices 8/16".to_string())
    );
    assert_eq!(track_voices_line(&app.tracks[bus]), None);

    let sampler_name = truncate_label(&app.tracks[sampler].name, NAME_MAX_CHARS);
    assert_eq!(
        name_menu_head(&mut app, &sampler_name),
        ["voices 64/128", "Change color"]
    );
    let synth_name = truncate_label(&app.tracks[synth].name, NAME_MAX_CHARS);
    assert_eq!(
        name_menu_head(&mut app, &synth_name),
        ["voices 8/16", "Change color"]
    );
    let bus_name = truncate_label(&app.tracks[bus].name, NAME_MAX_CHARS);
    assert_eq!(name_menu_head(&mut app, &bus_name), ["Change color"]);
}

/// Every track kind offers "Change color"; a track whose colour isn't
/// from its name resets to the neutral default instead.
#[test]
fn every_track_kind_offers_change_color() {
    let (app, path) = populated_app();
    for track in &app.tracks {
        let menu = track_color_menu(track);
        assert_eq!(menu.current, track_color(track), "{}", track.name);
        assert!(!menu.overridden, "{}", track.name);
        assert_eq!(
            menu.reset_label == RESET_TO_NAME_COLOR,
            track.has_own_color(),
            "{}",
            track.name
        );
    }
    let _ = std::fs::remove_file(path);
}

/// A key typed into a text field (here a track rename) never deletes
/// the selected placement.
#[test]
fn delete_while_renaming_a_track_leaves_the_placement_alone() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    select_some_placement(&mut app, &ctx);
    let before = placement_count(&app);
    let renamed = app.tracks[0].id;
    app.renames
        .track_rename
        .start(renamed, app.tracks[0].name.clone());
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, key(egui::Key::Backspace));
    frame(&mut app, &ctx, key(egui::Key::Delete));
    assert_eq!(
        app.renames.track_rename.target(),
        Some(&renamed),
        "the rename field kept the keys"
    );
    assert_eq!(placement_count(&app), before);
    let _ = std::fs::remove_file(path);
}

/// The Tracks keys wait behind a modal dialog, and fire once it is answered.
#[test]
fn delete_waits_behind_a_modal_dialog() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    select_some_placement(&mut app, &ctx);
    let before = placement_count(&app);
    crate::ui::window_placement::note_modal_dialog(&ctx);
    frame(&mut app, &ctx, key(egui::Key::Delete));
    assert_eq!(placement_count(&app), before, "the dialog has the key");
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, key(egui::Key::Delete));
    assert_eq!(placement_count(&app), before - 1, "answered: the key works");
    let _ = std::fs::remove_file(path);
}

/// The first MIDI placement, trimmed and pinned like an edge-dragged
/// one, selected by a click on it.
fn select_trimmed_midi_placement(app: &mut SlimphonicApp, ctx: &egui::Context) {
    app.tracks[0].midi_instances[0].placement = crate::clip_placement::Placement {
        start_beat: 0.0,
        trim_start: 0.5,
        length: crate::clip_placement::PlacementLength::Pinned(2.0),
    };
    let centre = placement_centres(app, ctx)[0];
    click(app, ctx, centre);
    let (_, sel) = app.selected_clip_instance().expect("selected");
    assert_eq!(sel.kind, ClipKind::Midi);
}

#[test]
fn a_click_on_a_trimmed_placement_then_an_empty_lane_stamps_its_exact_form() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    select_trimmed_midi_placement(&mut app, &ctx);
    assert!(app.loaded_clip.is_some());
    // An empty stretch of the same lane, well right of the original.
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let lane = probe.rows[0].1;
    let pos = egui::pos2(view.beat_to_x(lane, 8.0), lane.center().y);
    click(&mut app, &ctx, pos);
    let list = &app.tracks[0].midi_instances;
    assert_eq!(list.len(), 2);
    assert_eq!(list[1].placement.trim_start, 0.5);
    assert_eq!(
        list[1].placement.length,
        crate::clip_placement::PlacementLength::Pinned(2.0)
    );
    let snapped =
        crate::clip_placement::snapped_place(view.x_to_beat(lane, pos.x), app.snap_grid(), true);
    assert_eq!(list[1].placement.start_beat, snapped);
    let _ = std::fs::remove_file(path);
}

#[test]
fn stamping_the_loaded_clip_at_sixty_percent_of_a_cell_lands_on_the_left_line() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let midi_id = app.tracks[0].midi_instances[0].midi_id;
    app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(midi_id)));
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let lane = probe.rows[0].1;
    let step = app.snap_grid().step();
    click(
        &mut app,
        &ctx,
        egui::pos2(view.beat_to_x(lane, 12.0 + 0.6 * step), lane.center().y),
    );
    assert_eq!(app.tracks[0].midi_instances[1].placement.start_beat, 12.0);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_clip_loaded_from_the_browser_still_stamps_its_natural_form() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let midi_id = app.tracks[0].midi_instances[0].midi_id;
    app.tracks[0].midi_instances[0].placement.trim_start = 0.5;
    app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(midi_id)));
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let lane = probe.rows[0].1;
    click(
        &mut app,
        &ctx,
        egui::pos2(view.beat_to_x(lane, 12.0), lane.center().y),
    );
    let list = &app.tracks[0].midi_instances;
    assert_eq!(list.len(), 2);
    assert_eq!(list[1].placement.trim_start, 0.0);
    assert_eq!(
        list[1].placement.length,
        crate::clip_placement::PlacementLength::FollowsClip
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn ctrl_d_duplicates_the_selected_clip_right_after_it() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    select_trimmed_midi_placement(&mut app, &ctx);
    frame_ctrl_d(&mut app, &ctx);
    let list = &app.tracks[0].midi_instances;
    assert_eq!(list.len(), 2);
    assert_eq!(list[1].midi_id, list[0].midi_id);
    assert_eq!(list[1].placement.start_beat, 2.0, "start plus length");
    assert_eq!(list[1].placement.trim_start, 0.5);
    assert_eq!(
        list[1].placement.length,
        crate::clip_placement::PlacementLength::Pinned(2.0)
    );
    assert_eq!(list[0].placement.start_beat, 0.0, "the original stays");
    let _ = std::fs::remove_file(path);
}

#[test]
fn ctrl_d_selects_the_copy_and_is_one_undo_step() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    select_trimmed_midi_placement(&mut app, &ctx);
    let undo_depth = app.undo.undo_stack.len();
    frame_ctrl_d(&mut app, &ctx);
    assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
    let (_, sel) = app.selected_clip_instance().expect("still selected");
    assert_eq!(sel.instance_id, app.tracks[0].midi_instances[1].id);
    app.undo();
    assert_eq!(app.tracks[0].midi_instances.len(), 1);
    let _ = std::fs::remove_file(path);
}

#[test]
fn ctrl_d_duplicates_sample_and_automation_placements_too() {
    for kind in [ClipKind::Sample, ClipKind::Automation] {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let before = placement_count(&app);
        let centres = placement_centres(&mut app, &ctx);
        let selected = centres.iter().any(|&c| {
            click(&mut app, &ctx, c);
            app.selected_clip_instance()
                .is_some_and(|(_, s)| s.kind == kind)
        });
        assert!(selected, "{kind:?}");
        frame_ctrl_d(&mut app, &ctx);
        assert_eq!(placement_count(&app), before + 1, "{kind:?}");
        let (idx, sel) = app.selected_clip_instance().unwrap();
        let p = match kind {
            ClipKind::Sample => {
                app.tracks[idx]
                    .sample_instances
                    .iter()
                    .find(|c| c.id == sel.instance_id)
                    .unwrap()
                    .placement
            }
            _ => {
                app.tracks[idx]
                    .automation_instances
                    .iter()
                    .find(|c| c.id == sel.instance_id)
                    .unwrap()
                    .placement
            }
        };
        assert!(p.start_beat > 1.0, "{kind:?}: after the original");
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn ctrl_d_ignored_in_a_text_field() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    select_trimmed_midi_placement(&mut app, &ctx);
    let renamed = app.tracks[0].id;
    app.renames
        .track_rename
        .start(renamed, app.tracks[0].name.clone());
    frame(&mut app, &ctx, Vec::new());
    let before = placement_count(&app);
    frame_ctrl_d(&mut app, &ctx);
    assert_eq!(placement_count(&app), before);
    let _ = std::fs::remove_file(path);
}

/// The Tracks pane's safety net for refactoring `draw_central_panel`:
/// hovering and clicking across every row and column of a project
/// with every track kind must never panic or drop a track.
#[test]
fn every_track_kind_survives_a_hover_and_click_sweep() {
    let (mut app, path) = populated_app();
    let track_count = app.tracks.len();
    let ctx = crate::fonts::context();
    // Every row's centre line (the ruler, each track, the add row):
    // every header control, the lane every 80 px, and every placed
    // clip's body, plus each clip's two edge-grab zones.
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let mut points = Vec::new();
    let rows = std::iter::once(probe.ruler)
        .chain(probe.rows.iter().map(|(row, _)| *row))
        .chain(std::iter::once(probe.add_slot));
    for row in rows {
        let y = row.center().y;
        let header = (row.left() as i32 + 5..probe.split_x as i32).step_by(20);
        let lane = (probe.split_x as i32 + 10..row.right() as i32).step_by(80);
        points.extend(header.chain(lane).map(|x| egui::pos2(x as f32, y)));
    }
    points.extend(placement_centres(&mut app, &ctx));
    points.extend(placement_edge_points(&mut app, &ctx));
    for &pos in &points {
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
    }
    let press = |pressed, pos| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    // Half a second per click, so neighbouring clicks on one clip or
    // grid cell stay single clicks rather than pairing into doubles.
    let mut time = 0.0;
    let mut timed_frame = |app: &mut SlimphonicApp, events| {
        time += 0.25;
        let input = egui::RawInput {
            time: Some(time),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            app.draw_central_panel(ui);
        });
    };
    for &pos in &points {
        timed_frame(
            &mut app,
            vec![egui::Event::PointerMoved(pos), press(true, pos)],
        );
        timed_frame(&mut app, vec![press(false, pos)]);
    }
    assert_eq!(app.tracks.len(), track_count);
    // Proves the sweep reached real rows and a placed clip's body.
    assert!(app.focus_track_idx().is_some(), "no click selected a track");
    assert!(app.loaded_clip.is_some(), "no click landed on a clip");
    let _ = std::fs::remove_file(path);
}

/// While a clip is dragged its contents are drawn where it will land, and none at its old place.
#[test]
fn a_dragged_clip_shows_its_contents_where_it_will_land() {
    let (mut app, path) = populated_app();
    let _ = std::fs::remove_file(path);
    let ctx = crate::fonts::context();
    app.midi_library[0].notes.push(crate::midi_clip::MidiNote {
        id: 1,
        note: 60,
        start_beat: 0.0,
        length_beats: 1.0,
        velocity: 100,
        release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
        expressions: Vec::new(),
    });
    app.sample_library[0].natural_length_secs = 1.0;
    app.sample_library[0].overview = Some(crate::waveform_overview::WaveformOverview {
        channels: 2,
        buckets_per_second: 100.0,
        buckets: vec![[-1.0, 1.0, -1.0, 1.0]; 100],
    });
    let sample = crate::app_clips::ClipColor::color(&app.sample_library[0]);
    let wave = crate::name_color::lighten_toward_white(sample, 0.55);
    let content = crate::ui::tracks::clip_content_color();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let at = |row, beat| lane_point(&view, &probe, row, beat) + egui::vec2(0.0, 12.0);
    let drawn = |app: &mut SlimphonicApp, colour, row: usize, beats: (f32, f32)| {
        let lane = probe.rows[row].1;
        let area = egui::Rect::from_x_y_ranges(
            view.beat_to_x(lane, beats.0)..=view.beat_to_x(lane, beats.1),
            lane.y_range(),
        );
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let output = crate::headless_frame::run_frame(&ctx, input, |ui| {
            app.draw_central_panel(ui);
        });
        flat_shapes(&output.shapes)
            .iter()
            .filter(|s| area.contains(s.visual_bounding_rect().center()))
            .filter(|s| match s {
                egui::Shape::Rect(r) => r.fill == colour,
                egui::Shape::Path(p) => p.stroke.color == egui::epaint::ColorMode::Solid(colour),
                _ => false,
            })
            .count()
    };
    // Kind, press (row, beat), landing row, the colour of what shows its content.
    for (kind, (row, beat), to_row, colour) in [
        ("midi", (0, 1.0), 1, content),
        ("sample", (2, 1.5), 3, wave),
        ("automation", (4, 1.0), 4, content),
    ] {
        let before = drawn(&mut app, colour, row, (0.0, 4.0));
        assert!(before > 0, "{kind}: the placed clip shows its contents");
        let press = egui::Event::PointerButton {
            pos: at(row, beat),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(at(row, beat)), press],
        );
        for step in 1..=10 {
            let pos = at(row, beat) + (at(to_row, 12.0) - at(row, beat)) * (step as f32 / 10.0);
            frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        }
        assert_eq!(
            drawn(&mut app, colour, row, (0.0, 4.0)),
            0,
            "{kind}: old place"
        );
        assert!(
            drawn(&mut app, colour, to_row, (9.0, 17.0)) > 0,
            "{kind}: landing"
        );
        let release = egui::Event::PointerButton {
            pos: at(to_row, 12.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, &ctx, vec![release]);
        frame(&mut app, &ctx, Vec::new());
        app.undo();
    }
}
