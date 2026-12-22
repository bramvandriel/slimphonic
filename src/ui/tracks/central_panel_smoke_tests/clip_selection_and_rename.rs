use super::*;
use crate::lane_owner::LaneOwner;

/// One frame with `key` pressed under `modifiers`, through the main
/// window's rename shortcut as `update` runs it, the Browser inactive
/// (as after a click outside it).
fn key_frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    key: egui::Key,
    modifiers: egui::Modifiers,
) {
    app.browser_active = false;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        modifiers,
        events: vec![egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }],
        ..Default::default()
    };
    let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        app.handle_rename_shortcut(ctx);
        app.draw_central_panel(ui);
    });
}

/// F2 and Ctrl/Cmd+R, the two rename shortcuts.
const RENAME_KEYS: [(egui::Key, egui::Modifiers); 2] = [
    (egui::Key::F2, egui::Modifiers::NONE),
    (egui::Key::R, egui::Modifiers::COMMAND),
];

/// A position on some placed clip's body, found by clicking across
/// the lanes; that placement is left selected. The click is forgotten,
/// so the next one there is a single click, not a double.
fn a_placement_pos(app: &mut SlimphonicApp, ctx: &egui::Context) -> egui::Pos2 {
    frame(app, ctx, Vec::new());
    for y in (40..400).step_by(15) {
        for x in (150..1190).step_by(20) {
            let pos = egui::pos2(x as f32, y as f32);
            click(app, ctx, pos);
            if app.selected_clip_instance().is_some() {
                ctx.data_mut(|d| {
                    d.remove::<crate::ui::list_click::ClickTracker>(egui::Id::new(
                        "slimphonic_list_click",
                    ))
                });
                frame(app, ctx, Vec::new());
                return pos;
            }
        }
    }
    panic!("no click selected a placement");
}

/// The library clip the selected placement places.
fn selected_clip(app: &SlimphonicApp) -> ClipRef {
    let (idx, sel) = app
        .selected_clip_instance()
        .expect("a placement is selected");
    app.tracks[idx]
        .placed_clip(sel.kind, sel.instance_id)
        .unwrap()
}

/// Holds the primary button at `pos` past the long-press delay.
/// A Shift+click at `pos`, press and release on separate frames with
/// Shift held throughout, then a plain frame.
fn shift_click(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
    let shift = egui::Modifiers::SHIFT;
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: shift,
    };
    let t0 = ctx.input(|i| i.time) + 1.0;
    let run = |app: &mut SlimphonicApp, time: f64, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            time: Some(time),
            modifiers: shift,
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            app.draw_central_panel(ui);
        });
    };
    run(app, t0, vec![egui::Event::PointerMoved(pos)]);
    run(app, t0 + 0.05, vec![button(true)]);
    run(app, t0 + 0.1, vec![button(false)]);
    frame_at(app, ctx, t0 + 0.5, Vec::new());
}

#[test]
fn select_all_without_a_loaded_clip_is_deletable() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        app.loaded_clip = None;
        app.select_all_clips();
        assert!(app.loaded_clip.is_none());
        assert!(app.selected_clip_instance().is_some());
        frame(&mut app, &ctx, key(egui::Key::Delete));
        assert_eq!(placement_count(&app), 0);
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn dragging_a_clip_edge_is_one_undo_step_that_restores_the_length() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let before = placement_spans(&mut app, &ctx);
        let right_edge = placement_edge_points(&mut app, &ctx)[1];
        let depth = app.undo.undo_stack.len();
        drag(
            &mut app,
            &ctx,
            right_edge,
            right_edge + egui::vec2(60.0, 0.0),
            0.2,
        );
        let after = placement_spans(&mut app, &ctx);
        assert!(after[0].1 > before[0].1 + 10.0, "the right edge moved out");
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
        app.undo();
        let restored = placement_spans(&mut app, &ctx);
        assert_eq!(restored, before, "undo restores the length, others stay");
        let _ = std::fs::remove_file(path);
    });
}

/// A sample clip pinned to `pinned` beats, its right edge dragged `dx` points: the length it
/// ends at and the length of its audio.
fn sample_right_edge_drag(pinned: f32, dx: f32) -> (f32, f32) {
    let mut ends = (0.0, 0.0);
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let inst = &mut app.tracks[2].sample_instances[0];
        inst.placement.length = crate::clip_placement::PlacementLength::Pinned(pinned);
        let edge = placement_edge_points(&mut app, &ctx)[3];
        drag(&mut app, &ctx, edge, edge + egui::vec2(dx, 0.0), 0.2);
        let (lib, map) = (&app.sample_library, app.played_map());
        let inst = &app.tracks[2].sample_instances[0];
        ends = (
            inst.length_beats(lib, &map),
            inst.audio_end_length(lib, &map).unwrap(),
        );
        let _ = std::fs::remove_file(path);
    });
    ends
}

#[test]
fn a_sample_clips_right_edge_stops_at_the_end_of_its_audio() {
    let (length, audio) = sample_right_edge_drag(1.0, 600.0);
    assert!(
        (length - audio).abs() < 1e-3,
        "length {length}, audio {audio}"
    );
    assert!(audio > 1.0, "the clip did grow to its audio: {audio}");
}

#[test]
fn a_sample_clip_longer_than_its_audio_comes_back_to_it_on_the_first_drag() {
    // 5 beats is well past the test sample's audio (about 2 beats).
    let (length, audio) = sample_right_edge_drag(5.0, 30.0);
    assert!(
        (length - audio).abs() < 1e-3,
        "length {length}, audio {audio}"
    );
}

#[test]
fn the_clip_menus_remove_deletes_only_the_clicked_member() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let spots = placement_centres(&mut app, &ctx);
        select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
        let before = placement_count(&app);
        let members = app.clip_selection_resolved();
        let (idx, sel, _) = members[0];
        let (_, kept, _) = members[1];
        app.remove_clip_instance(&LaneOwner::Track(idx), sel.kind, sel.instance_id);
        app.prune_clip_selection();
        assert_eq!(placement_count(&app), before - 1);
        assert!(!app.clip_selection.contains(&sel), "the removed clip left");
        assert!(
            app.clip_selection.contains(&kept),
            "the other stays selected"
        );
        let _ = std::fs::remove_file(path);
    });
}

/// A Ctrl+click (the selection modifier) on a placement, on an empty selection
/// selects it, and never renames.
#[test]
fn a_ctrl_click_on_a_placement_selects_it_without_renaming() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let pos = a_placement_pos(&mut app, &ctx);
    app.clip_selection.clear();
    click_with(
        &mut app,
        &ctx,
        pos,
        egui::PointerButton::Primary,
        egui::Modifiers::COMMAND,
    );
    assert!(app.selected_clip_instance().is_some(), "selected");
    assert!(app.renames.clip_rename.target().is_none(), "no rename");
    let _ = std::fs::remove_file(path);
}

/// The rename click (Shift+click by default) on a placement renames its
/// library clip, the popup just above the placement.
#[test]
fn a_shift_click_on_a_placement_opens_the_clip_rename_just_above_it() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let pos = a_placement_pos(&mut app, &ctx);
    let clip = selected_clip(&app);
    app.clip_selection.clear();
    shift_click(&mut app, &ctx, pos);
    assert_eq!(app.renames.clip_rename.target(), Some(&clip));
    let anchor = app
        .renames
        .clip_rename_anchor
        .expect("anchored to the placement");
    assert!(anchor.contains(pos), "{anchor:?} holds {pos:?}");
    let popup = ctx
        .memory(|m| m.area_rect(egui::Id::new("clip_rename_popup")))
        .expect("the popup drew");
    assert!(
        popup.bottom() <= anchor.top() || popup.top() >= anchor.bottom(),
        "{popup:?} beside {anchor:?}, not over it"
    );
    assert!(
        (popup.center().x - anchor.center().x).abs() < 1.0
            || popup.left() <= 0.5
            || popup.right() >= 1199.5,
        "centered on the clip unless at a screen edge: {popup:?} {anchor:?}"
    );
    let _ = std::fs::remove_file(path);
}

/// F2 and Ctrl+R rename the selected placement's library clip (the
/// same popup, above the placement); Enter commits it.
#[test]
fn the_rename_shortcut_renames_the_selected_placements_clip() {
    for (k, modifiers) in RENAME_KEYS {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let pos = a_placement_pos(&mut app, &ctx);
        let clip = selected_clip(&app);
        key_frame(&mut app, &ctx, k, modifiers);
        assert_eq!(app.renames.clip_rename.target(), Some(&clip), "{k:?}");
        let anchor = app.renames.clip_rename_anchor.expect("anchored");
        assert!(anchor.contains(pos), "{k:?}: {anchor:?} holds {pos:?}");
        *app.renames.clip_rename.buffer_mut() = "Renamed".to_string();
        frame(&mut app, &ctx, key(egui::Key::Enter));
        assert!(
            app.renames.clip_rename.target().is_none(),
            "{k:?}: committed"
        );
        let name = app.clip_libraries().name(clip).unwrap();
        assert!(name.starts_with("Renamed"), "{k:?}: {name}");
        let _ = std::fs::remove_file(path);
    }
}

/// F2 and Ctrl+R rename every selected track, the field on the focus
/// track, unique names, one undo step.
#[test]
fn the_rename_shortcut_renames_every_selected_track_as_one_undo_step() {
    for (k, modifiers) in RENAME_KEYS {
        let (mut app, ctx, _) = buses(4);
        app.click_track(0, crate::track_selection::ClickMods::Plain);
        app.click_track(2, crate::track_selection::ClickMods::Toggle);
        let (first, focus) = (app.tracks[0].id, app.tracks[2].id);
        let untouched = (app.tracks[1].name.clone(), app.tracks[3].name.clone());
        key_frame(&mut app, &ctx, k, modifiers);
        assert!(
            app.renames.track_rename.is(&focus),
            "{k:?}: the field is on the focus track"
        );
        assert_eq!(app.renames.track_rename_group, vec![first, focus]);
        let undo_depth = app.undo.undo_stack.len();
        *app.renames.track_rename.buffer_mut() = "Drums".to_string();
        frame(&mut app, &ctx, key(egui::Key::Enter));
        let (a, b) = (app.tracks[0].name.clone(), app.tracks[2].name.clone());
        assert!(a.starts_with("Drums") && b.starts_with("Drums"), "{a}, {b}");
        assert_ne!(a, b, "unique");
        assert_eq!(
            (app.tracks[1].name.clone(), app.tracks[3].name.clone()),
            untouched
        );
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one undo step");
    }
}

/// A track click after a placement click makes the tracks what the
/// shortcut renames.
#[test]
fn after_a_track_click_the_shortcut_renames_the_track_not_the_placement() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    a_placement_pos(&mut app, &ctx);
    assert!(app.selected_clip_instance().is_some());
    app.click_track(1, crate::track_selection::ClickMods::Plain);
    key_frame(&mut app, &ctx, egui::Key::F2, egui::Modifiers::NONE);
    assert!(app.renames.clip_rename.target().is_none());
    assert!(app.renames.track_rename.is(&app.tracks[1].id));
    let _ = std::fs::remove_file(path);
}

/// Not while a text field has focus: there F2 and Ctrl+R are the
/// field's.
#[test]
fn the_rename_shortcut_waits_while_a_text_field_has_focus() {
    let (mut app, ctx, _) = buses(2);
    app.click_track(0, crate::track_selection::ClickMods::Plain);
    let mut text = String::new();
    for events in [Vec::new(), key(egui::Key::F2)] {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            egui::Window::new("field").show(ctx, |ui| {
                ui.text_edit_singleline(&mut text).request_focus();
            });
            app.handle_rename_shortcut(ctx);
            app.draw_central_panel(ui);
        });
    }
    assert!(app.renames.track_rename.target().is_none());
}

/// The rename click (Shift+click by default) on any track kind's name
/// renames that track, selected or not.
#[test]
fn a_shift_click_on_every_track_kinds_name_renames_it() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    for i in 0..app.tracks.len() {
        let id = app.tracks[i].id;
        shift_click(&mut app, &ctx, name_pos(&probe, i));
        assert!(
            app.renames.track_rename.is(&id),
            "{:?} track {i}",
            app.tracks[i].kind
        );
        app.renames.track_rename.finish();
        frame(&mut app, &ctx, Vec::new());
    }
    let _ = std::fs::remove_file(path);
}

/// A real drag of a free Automation track onto an Instrument's header
/// links it there; one automating another track is refused: nothing
/// moves and the status bar says why.
#[test]
fn a_free_automation_track_dragged_onto_an_instrument_links_or_snaps_back() {
    let (mut app, ctx, _) = empty_instruments(2);
    let ids = app.track_order();
    let fits = app.add_automation_track();
    let fits = app.tracks[fits].id;
    let foreign = app.add_automation_track();
    app.aim_lane(
        foreign,
        vec![parameters::ParameterId::PluginParam(
            parameters::ParameterOwner::TrackStrip(ids[1]),
            parameters::strip::VOLUME,
        )],
    );
    let foreign = app.tracks[foreign].id;
    app.selection = crate::Selection::None;
    app.undo.undo_stack.clear();
    // Rows: ids[0], ids[1], fits, foreign.
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let at = |i: usize, f: f32| {
        let row = probe.rows[i].0;
        egui::pos2(probe.rows[i].1.center().x, row.top() + row.height() * f)
    };
    let order = app.track_order();
    drag(&mut app, &ctx, name_pos(&probe, 3), at(0, 0.5), 0.2);
    assert_eq!(app.track_order(), order, "snapped back");
    assert!(app.undo.undo_stack.is_empty());
    let message = app.status.text().unwrap_or_default().to_string();
    assert!(message.starts_with("Can't link"), "{message}");

    drag(&mut app, &ctx, name_pos(&probe, 2), at(0, 0.5), 0.2);
    assert_eq!(app.track_order(), vec![ids[0], fits, ids[1], foreign]);
    let linked = app.tracks.iter().find(|t| t.id == fits).unwrap();
    assert_eq!(linked.parent_id, Some(ids[0]));
    assert_eq!(linked.linked_to, Some(ids[0]));
    assert_eq!(app.undo.undo_stack.len(), 1);
}

/// Right-clicks `pos` and returns what the next frame paints (the menu
/// last, on top).
fn right_click_texts(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    pos: egui::Pos2,
) -> Vec<(String, egui::Pos2)> {
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    painted_texts(app, ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
    painted_texts(app, ctx, vec![press(false)]);
    painted_texts(app, ctx, Vec::new())
}

/// A primary click on the text `label` in `texts`.
fn click_text(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    texts: &[(String, egui::Pos2)],
    label: &str,
) {
    let pos = texts
        .iter()
        .rev()
        .find(|(t, _)| t == label)
        .unwrap_or_else(|| panic!("{label} is painted"))
        .1
        + egui::vec2(4.0, 4.0);
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    painted_texts(app, ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
    painted_texts(app, ctx, vec![press(false)]);
    painted_texts(app, ctx, Vec::new());
}

/// The placed clip's menu offers Consolidate on one of two selected clips of a track only, and it
/// does what Ctrl+J does.
#[test]
fn the_clip_menu_consolidates_the_selected_clips() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let (track_id, midi_id) = (app.tracks[0].id, app.midi_library[0].id);
    app.create_midi_instance(0, midi_id, 8.0);
    let ids: Vec<u64> = app.tracks[0].midi_instances.iter().map(|i| i.id).collect();
    let select =
        |id: &u64| crate::app_clips::SelectedClipInstance::on_track(track_id, ClipKind::Midi, *id);
    for (selected, offered) in [(&ids[..1], false), (&ids[..], true)] {
        let picks = selected.iter().map(select).collect();
        app.clip_selection.replace(picks);
        app.dialogs.clip_menu = Some(crate::ui::tracks::ClipMenu {
            owner: LaneOwner::Track(0),
            kind: ClipKind::Midi,
            instance_id: ids[0],
            clip: ClipRef::Midi(midi_id),
            pos: egui::pos2(400.0, 300.0),
            rect: egui::Rect::NOTHING,
        });
        painted_texts(&mut app, &ctx, Vec::new());
        let texts = painted_texts(&mut app, &ctx, Vec::new());
        assert_eq!(texts.iter().any(|(t, _)| t == "Consolidate"), offered);
        if offered {
            click_text(&mut app, &ctx, &texts, "Consolidate");
        }
    }
    assert_eq!(app.tracks[0].midi_instances.len(), 1, "one clip");
    let _ = std::fs::remove_file(path);
}

/// "Add Automation" in an Instrument track's menu makes a Linked
/// Automation Track below it, whose own menu offers Delete only.
#[test]
fn add_automation_from_the_menu_and_a_linked_tracks_delete_only_menu() {
    let (mut app, ctx, _) = empty_instruments(2);
    let ids = app.track_order();
    app.undo.undo_stack.clear();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let texts = right_click_texts(&mut app, &ctx, name_pos(&probe, 0));
    click_text(&mut app, &ctx, &texts, "Add Automation");
    assert_eq!(app.tracks.len(), 3);
    let linked = &app.tracks[1];
    assert_eq!(linked.kind, crate::TrackKind::Automation);
    assert_eq!(linked.linked_to, Some(ids[0]));
    let linked_id = linked.id;
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");

    let probe = layout_at(&mut app, &ctx, 1200.0);
    let texts: Vec<(String, egui::Pos2)> = right_click_texts(&mut app, &ctx, name_pos(&probe, 1));
    let has = |label: &str| texts.iter().any(|(t, _)| t == label);
    assert!(has("Delete"), "{texts:?}");
    for absent in ["Rename", "Change color", "Add Automation", "Group"] {
        assert!(!has(absent), "{absent} offered on a linked track");
    }
    click_text(&mut app, &ctx, &texts, "Delete");
    assert_eq!(app.track_order(), ids);
    assert!(app.tracks.iter().all(|t| t.id != linked_id));
}

/// The Freeze and Bake pop-outs are in the menu of Instrument, Sample and
/// Recording tracks, Unfreeze instead of Freeze on a frozen one, and none of them on
/// a Bus, Group or Automation track.
#[test]
fn the_freeze_entries_are_offered_on_the_kinds_that_can_be_frozen() {
    use crate::TrackKind::*;
    let kinds = [Instrument, Sample, Recording, Bus, Group, Automation];
    let (mut app, ctx, _) = empty_instruments(kinds.len());
    for (track, kind) in app.tracks.iter_mut().zip(kinds) {
        track.kind = kind;
    }
    app.selection = crate::Selection::None;
    for (i, kind) in kinds.into_iter().enumerate() {
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let texts = right_click_texts(&mut app, &ctx, name_pos(&probe, i));
        let has = |label: &str| texts.iter().any(|(t, _)| t == label);
        assert!(has("Delete"), "{kind:?}: the menu is open: {texts:?}");
        let freezable = crate::app_freeze::can_freeze(kind);
        assert_eq!(has("Freeze"), freezable, "{kind:?}");
        assert_eq!(has("Bake"), freezable, "{kind:?}");
        assert!(!has("Unfreeze"), "{kind:?}");
        // Closed again for the next row.
        click_with(
            &mut app,
            &ctx,
            egui::pos2(1190.0, 690.0),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
    }
}

/// MIDI is recorded with the Record button and arming only: no kind's name menu starts a take.
#[test]
fn the_name_pills_menu_has_no_record_now_entry() {
    use crate::TrackKind::*;
    let kinds = [Instrument, Group, Recording, Midi];
    let (mut app, ctx, _) = empty_instruments(kinds.len());
    for (track, kind) in app.tracks.iter_mut().zip(kinds) {
        track.kind = kind;
    }
    app.selection = crate::Selection::None;
    for (i, kind) in kinds.into_iter().enumerate() {
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let texts = right_click_texts(&mut app, &ctx, name_pos(&probe, i));
        assert!(
            texts.iter().any(|(t, _)| t == "Delete"),
            "{kind:?}: the menu is open: {texts:?}"
        );
        assert!(!texts.iter().any(|(t, _)| t == "Record now"), "{kind:?}");
        click_with(
            &mut app,
            &ctx,
            egui::pos2(1190.0, 690.0),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
    }
}

/// A frozen track's menu offers Unfreeze in place of the Freeze
/// pop-out, and Freeze on an empty song says there is nothing to freeze.
#[test]
fn a_frozen_tracks_menu_offers_unfreeze_and_freeze_checks_the_song() {
    let (mut app, ctx, _) = empty_instruments(1);
    app.selection = crate::Selection::None;
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let texts = right_click_texts(&mut app, &ctx, name_pos(&probe, 0));
    click_text(&mut app, &ctx, &texts, "Freeze");
    let texts = painted_texts(&mut app, &ctx, Vec::new());
    click_text(&mut app, &ctx, &texts, "Audio only");
    assert_eq!(
        app.status.text(),
        Some("Nothing to freeze: the song is empty.")
    );
    app.tracks[0].frozen = Some(crate::Frozen {
        ..crate::Frozen::stub()
    });
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let texts = right_click_texts(&mut app, &ctx, name_pos(&probe, 0));
    let has = |label: &str| texts.iter().any(|(t, _)| t == label);
    assert!(has("Unfreeze"), "{texts:?}");
    assert!(!has("Freeze"));
}

/// The entries of the name menu opened on row `i`, top to bottom, from "Change color" on.
fn name_menu_entries(app: &mut SlimphonicApp, ctx: &egui::Context, i: usize) -> Vec<String> {
    let probe = layout_at(app, ctx, 1200.0);
    let texts = right_click_texts(app, ctx, name_pos(&probe, i));
    menu_column(&texts)
}

/// The labels in the column of "Change color", top to bottom.
fn menu_column(texts: &[(String, egui::Pos2)]) -> Vec<String> {
    let x = texts
        .iter()
        .rev()
        .find(|(t, _)| t == "Change color")
        .unwrap()
        .1
        .x;
    let mut column: Vec<_> = texts
        .iter()
        .filter(|(_, p)| (p.x - x).abs() < 1.0)
        .collect();
    column.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
    column.into_iter().map(|(t, _)| t.clone()).collect()
}

/// The track menu's order (Change Instrument under Change color, Freeze and Bake as pop-outs,
/// Add Track below above Add Automation), what the pop-outs hold, and that Add Track below
/// lands a new track under its track, a sibling inside a Group.
#[test]
fn the_track_menu_orders_its_entries_and_adds_a_track_below() {
    let (mut app, ctx, _) = empty_instruments(3);
    app.tracks[1].kind = crate::TrackKind::Sample;
    let entries = |app: &mut SlimphonicApp, i| name_menu_entries(app, &ctx, i);
    let close = |app: &mut SlimphonicApp| {
        let away = egui::pos2(1190.0, 690.0);
        click_with(
            app,
            &ctx,
            away,
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
    };
    let tail = ["Freeze", "Bake", "Add Track below", "Add Automation"];
    let instrument = entries(&mut app, 0);
    assert_eq!(
        instrument[..4],
        ["Change color", "Change Instrument", "Rename", "Delete"]
    );
    assert_eq!(instrument[instrument.len() - 4..], tail);
    close(&mut app);
    let sample = entries(&mut app, 1);
    assert_eq!(sample[..3], ["Change color", "Rename", "Delete"]);
    assert_eq!(sample[sample.len() - 4..], tail);
    close(&mut app);

    // Each pop-out's entries; Bake's "Audio only" is for an Instrument track alone.
    let popout = |app: &mut SlimphonicApp, row, label: &str| {
        let probe = layout_at(app, &ctx, 1200.0);
        let texts = right_click_texts(app, &ctx, name_pos(&probe, row));
        click_text(app, &ctx, &texts, label);
        let opened = painted_texts(app, &ctx, Vec::new());
        close(app);
        let at = |t: &(String, egui::Pos2)| t.0.starts_with("Audio");
        opened
            .iter()
            .filter(|t| at(t))
            .map(|t| t.0.clone())
            .collect::<Vec<_>>()
    };
    let both = ["Audio only", "Audio and effects"];
    assert_eq!(popout(&mut app, 0, "Freeze"), both);
    assert_eq!(popout(&mut app, 0, "Bake"), both);
    assert_eq!(popout(&mut app, 1, "Bake"), ["Audio and effects"]);

    let ids = app.track_order();
    let add_below = |app: &mut SlimphonicApp, row, entry: &str| {
        let probe = layout_at(app, &ctx, 1200.0);
        let texts = right_click_texts(app, &ctx, name_pos(&probe, row));
        click_text(app, &ctx, &texts, "Add Track below");
        let texts = painted_texts(app, &ctx, Vec::new());
        click_text(app, &ctx, &texts, entry);
    };
    app.undo.undo_stack.clear();
    add_below(&mut app, 0, "+ Bus");
    assert_eq!(app.tracks[1].kind, crate::TrackKind::Bus);
    assert_eq!(app.track_order()[2..], ids[1..]);
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");
    let added = app.track_order();
    app.undo();
    assert_eq!(app.track_order(), ids);
    app.redo();
    assert_eq!(app.track_order(), added);

    let group = app.group_tracks(&[ids[1]]).expect("grouped");
    // Group, its member (the Sample track), then the new track's neighbours.
    let member_row = app.tracks.iter().position(|t| t.id == ids[1]).unwrap();
    add_below(&mut app, member_row, "+ Bus");
    let new = &app.tracks[member_row + 1];
    assert_eq!(
        (new.kind, new.parent_id),
        (crate::TrackKind::Bus, Some(group))
    );

    // A parent that refuses the kind (a Group takes no Group, a Linked Automation Track's
    // Instrument takes no Bus): the track lands under the nearest ancestor that does.
    let end_of = |app: &SlimphonicApp, id| {
        let block = crate::track_hierarchy::subtree(&app.tracks, id);
        app.tracks
            .iter()
            .rposition(|t| block.contains(&t.id))
            .unwrap()
            + 1
    };
    let at = end_of(&app, group);
    add_below(&mut app, member_row, "+ Group");
    assert_eq!(
        (app.tracks[at].kind, app.tracks[at].parent_id),
        (crate::TrackKind::Group, None)
    );
    let linked = app.add_automation_for(ids[0], false).expect("linked");
    let at = end_of(&app, ids[0]);
    app.add_track_below(linked, PickedInstrument::Bus);
    assert_eq!(
        (app.tracks[at].kind, app.tracks[at].parent_id),
        (crate::TrackKind::Bus, None)
    );
}

pub(super) fn frozen_at(tap: crate::audio::TapPoint) -> crate::Frozen {
    crate::Frozen {
        tap,
        ..crate::Frozen::stub()
    }
}

fn midi_lengths(app: &SlimphonicApp, row: usize) -> Vec<crate::clip_placement::PlacementLength> {
    app.tracks[row]
        .midi_instances
        .iter()
        .map(|i| i.placement.length)
        .collect()
}

/// A Ctrl+drag of a selected set that touches a frozen track is refused at the press: no copy is
/// made, so nothing is left behind and no undo step is pushed.
#[test]
fn a_refused_ctrl_set_copy_onto_a_frozen_track_leaves_nothing_behind() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (1, 8.0)]);
        app.clip_selection.extend(sels);
        app.tracks[1].frozen = Some(frozen_at(crate::audio::TapPoint::Dry));
        let depth = app.undo.undo_stack.len();
        drag_clip(&mut app, &ctx, (0, 4.0), (0, 7.0), egui::Modifiers::COMMAND);
        assert_eq!(midi_starts(&app, 0), vec![4.0]);
        assert_eq!(midi_starts(&app, 1), vec![8.0]);
        assert_eq!(app.undo.undo_stack.len(), depth, "no stray undo step");
    });
}

/// A drag, a trim and Delete on a frozen track's clip change nothing and the
/// Status bar says to unfreeze; once unfrozen the same gestures work.
#[test]
fn a_drag_a_trim_and_delete_on_a_frozen_tracks_clip_change_nothing() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (1, 4.0)]);
        let name = app.tracks[0].name.clone();
        let message = format!("Unfreeze {name} to edit it");
        app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Dry));
        let lengths = midi_lengths(&app, 0);

        drag_clip(&mut app, &ctx, (0, 4.0), (0, 8.0), egui::Modifiers::NONE);
        assert_eq!(midi_starts(&app, 0), vec![4.0], "no move");
        assert_eq!(app.status.text(), Some(message.as_str()));

        app.status.clear();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let view = view_of(&app);
        let edge = lane_point(&view, &probe, 0, 5.99);
        let beyond = lane_point(&view, &probe, 0, 9.0);
        drag_with(&mut app, &ctx, edge, beyond, egui::Modifiers::NONE);
        assert_eq!(midi_lengths(&app, 0), lengths, "no trim");
        assert_eq!(midi_starts(&app, 0), vec![4.0]);
        assert_eq!(app.status.text(), Some(message.as_str()));

        app.status.clear();
        app.clip_selection.extend([sels[0]]);
        app.delete_selected_clips();
        assert_eq!(app.tracks[0].midi_instances.len(), 1, "no delete");
        assert_eq!(app.status.text(), Some(message.as_str()));

        // The unfrozen neighbour still edits, by the same gestures.
        let neighbour = midi_lengths(&app, 1);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let edge = lane_point(&view, &probe, 1, 5.99);
        let beyond = lane_point(&view, &probe, 1, 9.0);
        drag_with(&mut app, &ctx, edge, beyond, egui::Modifiers::NONE);
        assert_ne!(midi_lengths(&app, 1), neighbour, "the trim works elsewhere");
        drag_clip(&mut app, &ctx, (1, 4.0), (1, 2.0), egui::Modifiers::NONE);
        assert_eq!(midi_starts(&app, 1), vec![1.0]);

        // Unfreezing lifts the lock.
        app.tracks[0].frozen = None;
        drag_clip(&mut app, &ctx, (0, 4.0), (0, 8.0), egui::Modifiers::NONE);
        assert_eq!(midi_starts(&app, 0), vec![7.0]);
        app.clip_selection.replace(vec![sels[0]]);
        app.delete_selected_clips();
        assert!(app.tracks[0].midi_instances.is_empty());
    });
}

#[test]
fn nothing_dropped_or_pasted_lands_on_a_frozen_lane() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _ctx, sels) = clips_on_three_tracks(&[(1, 4.0)]);
        let clip = app.midi_library[0].id;
        app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Wet));
        app.drop_on_track(0, DragPayload::MidiFromLibrary(clip), 8.0, true);
        assert!(
            app.tracks[0].midi_instances.is_empty(),
            "the drop was refused"
        );
        assert!(app
            .status
            .text()
            .is_some_and(|m| m.starts_with("Unfreeze ")));

        app.status.clear();
        app.clip_selection.replace(vec![sels[0]]);
        app.copy_selected_clips();
        app.selection = crate::Selection::None;
        app.click_track(0, crate::track_selection::ClickMods::Plain);
        app.paste_clips_at_playhead();
        assert!(
            app.tracks[0].midi_instances.is_empty(),
            "the paste was refused"
        );
        assert!(app
            .status
            .text()
            .is_some_and(|m| m.starts_with("Unfreeze ")));

        app.tracks[0].frozen = None;
        app.drop_on_track(0, DragPayload::MidiFromLibrary(clip), 8.0, true);
        assert_eq!(app.tracks[0].midi_instances.len(), 1);
    });
}

#[test]
fn a_set_move_with_a_frozen_member_is_refused() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _ctx, sels) = clips_on_three_tracks(&[(1, 4.0), (2, 4.0)]);
        app.tracks[2].frozen = Some(frozen_at(crate::audio::TapPoint::Wet));
        app.clip_selection.replace(sels.clone());
        let source = sels[0];
        app.drop_on_track(
            1,
            DragPayload::Instance {
                kind: source.kind,
                source: LaneOwner::Track(1),
                instance_id: source.instance_id,
                grab_offset_beats: 0.0,
            },
            8.0,
            true,
        );
        assert_eq!(midi_starts(&app, 1), vec![4.0]);
        assert_eq!(midi_starts(&app, 2), vec![4.0]);
        assert!(app
            .status
            .text()
            .is_some_and(|m| m.starts_with("Unfreeze ")));
    });
}

#[test]
fn a_time_only_set_move_over_a_frozen_row_goes_through() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _ctx, sels) = clips_on_three_tracks(&[(1, 4.0), (2, 4.0)]);
        app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Wet));
        app.clip_selection.replace(sels.clone());
        app.drop_on_track(
            0,
            DragPayload::Instance {
                kind: sels[0].kind,
                source: LaneOwner::Track(1),
                instance_id: sels[0].instance_id,
                grab_offset_beats: 0.0,
            },
            8.0,
            true,
        );
        assert_eq!(midi_starts(&app, 1), vec![8.0]);
        assert_eq!(midi_starts(&app, 2), vec![8.0]);
    });
}

#[test]
fn an_input_gain_drag_on_a_tracks_row_is_one_step() {
    let (mut app, ctx, _) = empty_instruments(1);
    app.selection = crate::Selection::None;
    let id = app.tracks[0].id;
    let gain = |app: &SlimphonicApp| parameters::track_input_gain(&app.tracks[0]).get();
    let _ = layout_at(&mut app, &ctx, 1200.0);
    let (_, gain_rect): (egui::Rect, egui::Rect) = ctx
        .data(|d| d.get_temp(egui::Id::new(("input_knob_rects", id))))
        .expect("the knobs are drawn");
    app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
    app.undo.undo_stack.clear();
    app.mark_saved();
    let start = gain(&app);
    let at = gain_rect.center();
    drag_with(
        &mut app,
        &ctx,
        at,
        at - egui::vec2(0.0, 40.0),
        egui::Modifiers::NONE,
    );
    let moved = gain(&app);
    assert_ne!(moved, start);
    assert_eq!(app.undo.undo_stack.len(), 1);
    assert!(app.has_unsaved_work());
    app.undo();
    assert_eq!(gain(&app), start);
    app.redo();
    assert_eq!(gain(&app), moved);
}

#[test]
fn a_frozen_tracks_input_knobs_are_inactive_and_a_drag_does_not_move_them() {
    let (mut app, ctx, _) = empty_instruments(1);
    app.selection = crate::Selection::None;
    let gain = |app: &SlimphonicApp| parameters::track_input_gain(&app.tracks[0]).get();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let id = app.tracks[0].id;
    let (_, gain_rect): (egui::Rect, egui::Rect) = ctx
        .data(|d| d.get_temp(egui::Id::new(("input_knob_rects", id))))
        .expect("the knobs are drawn");
    let _ = probe;
    let start = gain_rect.center();
    let end = start - egui::vec2(0.0, 40.0);
    let before = gain(&app);
    app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Dry));
    // One frame so the cover is in the hit-test of the press.
    let _ = layout_at(&mut app, &ctx, 1200.0);
    drag_with(&mut app, &ctx, start, end, egui::Modifiers::NONE);
    assert_eq!(gain(&app), before, "frozen: the knob stays put");
    app.tracks[0].frozen = None;
    let _ = layout_at(&mut app, &ctx, 1200.0);
    drag_with(&mut app, &ctx, start, end, egui::Modifiers::NONE);
    assert_ne!(gain(&app), before, "unfrozen: the same drag turns it");
}

#[test]
fn a_frozen_track_shows_a_snowflake_before_its_name_and_names_the_tap() {
    let (mut app, ctx, _) = empty_instruments(1);
    app.selection = crate::Selection::None;
    let name = app.tracks[0].name.clone();
    let has_flake = |texts: &[(String, egui::Pos2)]| {
        texts
            .iter()
            .any(|(t, _)| *t == format!("{} {name}", crate::ui::icons::SNOWFLAKE))
    };
    assert!(!has_flake(&painted_texts(&mut app, &ctx, Vec::new())));
    app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Dry));
    assert!(has_flake(&painted_texts(&mut app, &ctx, Vec::new())));
    assert_eq!(
        app.tracks[0].freeze_hover().as_deref(),
        Some(crate::texts::text("tracks.frozen_dry"))
    );
    app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Wet));
    assert_eq!(
        app.tracks[0].freeze_hover().as_deref(),
        Some(crate::texts::text("tracks.frozen_wet"))
    );
    app.tracks[0].frozen = None;
    assert!(!has_flake(&painted_texts(&mut app, &ctx, Vec::new())));
}

/// A Linked Automation Track's targets dialog lists only its parent
/// and has no "Add last tweaked"; a free one's lists every track.
#[test]
fn a_linked_tracks_targets_dialog_lists_only_its_parent() {
    let (mut app, ctx, _) = empty_instruments(1);
    let ins = app.tracks[0].id;
    let bus = app.add_track(InstrumentKind::Bus);
    app.tracks[bus].name = "Other bus".to_string();
    let linked = app.add_automation_for(ins, true).unwrap();
    let free = app.add_automation_track();
    let free = app.tracks[free].id;
    let row_of = |app: &SlimphonicApp, id: u64| app.tracks.iter().position(|t| t.id == id);
    let dialog_texts = |app: &mut SlimphonicApp, id: u64| {
        app.selection = crate::Selection::single(id);
        let probe = layout_at(app, &ctx, 1200.0);
        let pos = name_pos(&probe, row_of(app, id).unwrap());
        click_with(
            app,
            &ctx,
            pos,
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        let texts: Vec<String> = painted_texts(app, &ctx, Vec::new())
            .into_iter()
            .map(|(t, _)| t)
            .collect();
        // Closed again by a click elsewhere, for the next one.
        click_with(
            app,
            &ctx,
            egui::pos2(1190.0, 690.0),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        texts
    };
    let texts = dialog_texts(&mut app, linked);
    let has = |texts: &[String], s: &str| texts.iter().any(|t| t.contains(s));
    assert!(has(&texts, "Automation targets:"), "the dialog is open");
    assert!(has(&texts, "Linked automation"), "{texts:?}");
    assert!(!has(&texts, "Add last tweaked"));
    assert!(
        has(
            &texts,
            &format!("{} (empty)", crate::ui::icons::FOLD_CLOSED)
        ),
        "its parent: {texts:?}"
    );
    assert!(
        !has(
            &texts,
            &format!("{} Other bus", crate::ui::icons::FOLD_CLOSED)
        ),
        "no other track"
    );

    let texts = dialog_texts(&mut app, free);
    assert!(has(&texts, "Add last tweaked"), "{texts:?}");
    assert!(has(
        &texts,
        &format!("{} Other bus", crate::ui::icons::FOLD_CLOSED)
    ));
    assert!(has(
        &texts,
        &format!("{} (empty)", crate::ui::icons::FOLD_CLOSED)
    ));
}

/// One frame of the Tracks pane at the test screen size, its shapes.
pub(super) fn shapes_of(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<egui::Shape> {
    let output = crate::headless_frame::run_frame(
        ctx,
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
    flat_shapes(&output.shapes)
}

/// The filled rects painted exactly on `row`'s height, `(rect, fill)`.
fn rects_on_row(shapes: &[egui::Shape], row: egui::Rect) -> Vec<(egui::Rect, egui::Color32)> {
    shapes
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Rect(r) if r.rect.y_range() == row.y_range() => Some((r.rect, r.fill)),
            _ => None,
        })
        .collect()
}

/// A Collapsed Instrument row is the ordinary row at 3 px: the lane's
/// dark background, and its MIDI clip a 3 px box in the track's
/// colour, over the clip's span; no name, no knobs, no buttons.
#[test]
fn a_collapsed_instrument_row_is_its_lane_at_three_pixels() {
    let (mut app, path) = populated_app();
    app.selection = crate::Selection::None;
    app.tracks[0].height.state = HeightState::Collapsed;
    app.refresh_track_layout();
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let shapes = shapes_of(&mut app, &ctx);
    let track = &app.tracks[0];
    let (row, lane) = probe.rows[0];
    assert_eq!(row.height(), 3.0);
    let on_row = rects_on_row(&shapes, row);
    assert!(
        on_row.contains(&(lane, ctx.global_style().visuals.extreme_bg_color)),
        "the lane's dark background, 3 px high"
    );
    let clip = &track.midi_instances[0];
    let len = clip.effective_length(&app.midi_library, app.bar_beats());
    let view = view_of(&app);
    let (x0, x1) = (
        view.beat_to_x(lane, clip.start_beat),
        view.beat_to_x(lane, clip.start_beat + len),
    );
    let boxes: Vec<_> = on_row
        .iter()
        .filter(|(r, fill)| *fill == track_color(track) && r.height() == 3.0)
        .collect();
    assert_eq!(boxes.len(), 1, "one 3 px box in the clip colour");
    assert!((boxes[0].0.left() - x0).abs() < 0.01 && (boxes[0].0.right() - x1).abs() < 0.01);
    let band = row.expand2(egui::vec2(0.0, 3.0));
    assert!(
        !shapes
            .iter()
            .any(|s| matches!(s, egui::Shape::Text(t) if band.contains(t.pos))),
        "no name, mute/solo or height buttons"
    );
    let knobs: Option<(egui::Rect, egui::Rect)> =
        ctx.data(|d| d.get_temp(egui::Id::new(("input_knob_rects", track.id))));
    assert!(knobs.is_none(), "no input knobs");
    let _ = std::fs::remove_file(path);
}

/// A Collapsed Bus has no lane: only its row's tint is painted.
#[test]
fn a_collapsed_bus_paints_only_its_tint() {
    let (mut app, path) = populated_app();
    let bus = app.tracks.len() - 1;
    app.tracks[bus].height.state = HeightState::Collapsed;
    app.click_track(bus, crate::track_selection::ClickMods::Plain);
    app.refresh_track_layout();
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let shapes = shapes_of(&mut app, &ctx);
    let (row, _) = probe.rows[bus];
    assert_eq!(row.height(), 3.0);
    let tint = blend_color(
        ctx.global_style().visuals.panel_fill,
        track_color(&app.tracks[bus]),
        0.15,
    );
    assert_eq!(rects_on_row(&shapes, row), vec![(row, tint)]);
    let _ = std::fs::remove_file(path);
}

/// Plan 2.5: a click anywhere on a Collapsed track's band (here on its
/// clip, off the 3 px row) selects it and nothing else; a second
/// click sets it back to Standard as one undo step.
#[test]
fn a_collapsed_line_selects_on_a_click_and_expands_on_the_second() {
    let (mut app, path) = populated_app();
    app.tracks[0].height.state = HeightState::Collapsed;
    app.click_track(1, crate::track_selection::ClickMods::Plain);
    app.refresh_track_layout();
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let (row, lane) = probe.rows[0];
    let clip = &app.tracks[0].midi_instances[0];
    let length = clip.effective_length(&app.midi_library, app.bar_beats());
    let x = view_of(&app).beat_to_x(lane, clip.start_beat + length / 2.0);
    // Off the line, inside the taller click band (and over the gap
    // into the next row's edge, which the band wins).
    let pos = egui::pos2(x, row.center().y + 3.0);
    let undo_depth = app.undo.undo_stack.len();
    let primary = egui::PointerButton::Primary;
    click_with(&mut app, &ctx, pos, primary, egui::Modifiers::NONE);
    assert_eq!(selected_rows(&app), vec![0], "the click selects the track");
    assert_eq!(app.tracks[0].height.state, HeightState::Collapsed);
    assert!(app.selected_clip_instance().is_none(), "no clip selected");
    assert!(app.dragging.is_none() && !app.renames.track_rename.is(&app.tracks[0].id));
    assert_eq!(app.undo.undo_stack.len(), undo_depth);
    click_with(&mut app, &ctx, pos, primary, egui::Modifiers::NONE);
    assert_eq!(app.tracks[0].height.state, HeightState::Standard);
    assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one undo step");
    assert_eq!(layout_at(&mut app, &ctx, 1200.0).rows[0].0.height(), 38.0);
    app.undo();
    assert_eq!(app.tracks[0].height.state, HeightState::Collapsed);
    let _ = std::fs::remove_file(path);
}

/// Plan 2.1 state 3 and 2.4: an Expanded row's lane is the multiple of
/// its Standard one, while its header (input knobs, name) and its
/// Mixer strip (knobs, routing endpoint) stay exactly where they were
/// at Standard.
#[test]
fn an_expanded_row_scales_its_lane_and_keeps_header_and_strip_in_place() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let id = app.tracks[0].id;
    let measure = |app: &mut SlimphonicApp| {
        let (probe, _) = both_panes(app, &ctx);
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
                app.draw_mixer(ui);
                app.draw_central_panel(ui);
            },
        );
        // Every text in the row's header: the name, M and S.
        let (row, lane) = probe.rows[0];
        let header_texts: Vec<(String, egui::Pos2)> = flat_shapes(&output.shapes)
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Text(t) if t.pos.x < lane.left() && row.contains(t.pos) => {
                    Some((t.galley.text().to_string(), t.pos))
                }
                _ => None,
            })
            .collect();
        assert!(header_texts.len() >= 3, "{header_texts:?}");
        let knobs: (egui::Rect, egui::Rect) = ctx
            .data(|d| d.get_temp(egui::Id::new(("input_knob_rects", id))))
            .expect("input knobs drawn");
        let strip: Vec<egui::Rect> = ["mixer_pan", "mixer_vol"]
            .iter()
            .map(|salt| {
                ctx.read_response(egui::Id::new((*salt, 0_usize)))
                    .expect("strip knob drawn")
                    .rect
            })
            .collect();
        let endpoint = ctx
            .data(|d| {
                d.get_temp::<std::collections::HashMap<u64, crate::ui::mixer::ConnectorPos>>(
                    egui::Id::new(crate::ui::mixer::ENDPOINT_PROBE_ID),
                )
            })
            .and_then(|m| m.get(&id).copied())
            .expect("endpoint drawn");
        (probe.rows[0], header_texts, knobs, strip, endpoint)
    };
    let standard = measure(&mut app);
    app.tracks[0].height.state = HeightState::Expanded;
    app.refresh_track_layout();
    let expanded = measure(&mut app);
    let ((row_s, lane_s), (row_e, lane_e)) = (standard.0, expanded.0);
    assert_eq!(row_e.top(), row_s.top());
    assert_eq!(row_e.height(), 2.0 * row_s.height());
    assert_eq!(lane_e.x_range(), lane_s.x_range());
    assert_eq!(lane_e.y_range(), row_e.y_range(), "the lane spans the row");
    assert_eq!(lane_e.height(), 2.0 * lane_s.height());
    assert_eq!(expanded.1, standard.1, "the name, M and S stay put");
    assert_eq!(expanded.2, standard.2, "the input knobs stay put");
    assert_eq!(expanded.3, standard.3, "the strip's knobs stay put");
    assert_eq!(expanded.4, standard.4, "the routing endpoint stays put");
    let _ = std::fs::remove_file(path);
}

/// A set drag keeps the whole selection, on the moved clips; a Ctrl copy selects the copies;
/// a refused move or copy (a frozen member) leaves the selection as it was.
#[test]
fn a_set_drag_keeps_its_selection_whatever_the_outcome() {
    crate::settings::with_temp_config_home(|| {
        for (frozen, mods, expect) in [
            (false, egui::Modifiers::NONE, [6.0, 10.0]),
            (false, egui::Modifiers::COMMAND, [6.0, 10.0]),
            (true, egui::Modifiers::NONE, [4.0, 8.0]),
            (true, egui::Modifiers::COMMAND, [4.0, 8.0]),
        ] {
            let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (1, 8.0)]);
            app.clip_selection.extend(sels);
            if frozen {
                app.tracks[1].frozen = Some(frozen_at(crate::audio::TapPoint::Dry));
            }
            drag_clip(&mut app, &ctx, (0, 4.0), (0, 7.0), mods);
            let mut selected: Vec<f32> = app
                .clip_selection
                .iter()
                .filter_map(|s| {
                    let track = app.tracks.iter().find(|t| Some(t.id) == s.track_id())?;
                    let inst = track
                        .midi_instances
                        .iter()
                        .find(|i| i.id == s.instance_id)?;
                    Some(inst.start_beat)
                })
                .collect();
            selected.sort_by(f32::total_cmp);
            assert_eq!(selected, expect, "frozen {frozen}, mods {mods:?}");
        }
    });
}

/// Presses the edge of the clip on `row` (`edge_beat` just inside it) and drops at `to_beat`.
fn drag_clip_edge(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    row: usize,
    edge_beat: f32,
    to_beat: f32,
) {
    let probe = layout_at(app, ctx, 1200.0);
    let view = view_of(app);
    let from = lane_point(&view, &probe, row, edge_beat);
    let to = lane_point(&view, &probe, row, to_beat);
    drag_with(app, ctx, from, to, egui::Modifiers::NONE);
}

/// `(start, length)` of the one clip on each of rows 0 and 1.
fn midi_spans(app: &SlimphonicApp) -> [(f32, f32); 2] {
    [0, 1].map(|row| {
        let p = &app.tracks[row].midi_instances[0].placement;
        (p.start_beat, p.effective_length(2.0))
    })
}

#[test]
fn trimming_a_selected_clips_right_edge_lengthens_every_selected_clip() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (1, 8.0)]);
        app.clip_selection.extend(sels);
        drag_clip_edge(&mut app, &ctx, 0, 5.99, 8.0);
        assert_eq!(midi_spans(&app), [(4.0, 4.0), (8.0, 4.0)]);
    });
}

#[test]
fn trimming_a_selected_clips_left_edge_shortens_every_selected_clip_from_the_left() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (1, 8.0)]);
        app.clip_selection.extend(sels);
        drag_clip_edge(&mut app, &ctx, 0, 4.01, 4.5);
        assert_eq!(midi_spans(&app), [(4.5, 1.5), (8.5, 1.5)]);
    });
}

#[test]
fn a_clip_at_its_limit_stops_while_the_others_follow() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (1, 8.0)]);
        app.tracks[0].midi_instances[0].placement.length =
            crate::clip_placement::PlacementLength::Pinned(4.0);
        app.clip_selection.extend(sels);
        // The dragged clip's right edge goes from 8 to 5 (length 1), the short clip's from 10
        // to 7, which is past its start: it stops at its minimum length.
        drag_clip_edge(&mut app, &ctx, 0, 7.99, 5.0);
        let [(_, dragged), (start, short)] = midi_spans(&app);
        assert_eq!(dragged, 1.0);
        assert_eq!(start, 8.0);
        assert!(
            short > 0.0 && short < 1.0,
            "the short clip stops at its minimum: {short}"
        );
        drag_clip_edge(&mut app, &ctx, 0, 4.99, 6.0);
        assert_eq!(
            midi_spans(&app)[0].1,
            2.0,
            "the dragged clip follows the pointer on"
        );
        assert_eq!(
            midi_spans(&app)[1].1,
            short + 1.0,
            "so does the short one, from its limit"
        );
    });
}

#[test]
fn a_multi_clip_trim_is_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (1, 8.0)]);
        app.clip_selection.extend(sels);
        let depth = app.undo.undo_stack.len();
        drag_clip_edge(&mut app, &ctx, 0, 5.99, 8.0);
        assert_eq!(app.undo.undo_stack.len(), depth + 1);
        app.undo();
        assert_eq!(midi_spans(&app), [(4.0, 2.0), (8.0, 2.0)]);
    });
}

#[test]
fn trimming_an_unselected_clip_trims_only_it() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (1, 8.0)]);
        app.clip_selection.extend([sels[1]]);
        drag_clip_edge(&mut app, &ctx, 0, 5.99, 8.0);
        assert_eq!(midi_spans(&app), [(4.0, 4.0), (8.0, 2.0)]);
    });
}

#[test]
fn a_selection_across_tracks_and_kinds_trims_together() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        app.select_all_clips();
        let before = placement_spans(&mut app, &ctx);
        assert_eq!(before.len(), 4, "a MIDI, two sample and an automation clip");
        let midi_right_edge = placement_edge_points(&mut app, &ctx)[1];
        drag(
            &mut app,
            &ctx,
            midi_right_edge,
            midi_right_edge + egui::vec2(60.0, 0.0),
            0.2,
        );
        let after = placement_spans(&mut app, &ctx);
        for (i, (was, now)) in before.iter().zip(&after).enumerate() {
            // The two sample clips (1 and 2) already end at their audio's end.
            let grew = !(1..=2).contains(&i);
            assert_eq!(
                now.1 > was.1 + 10.0,
                grew,
                "right edge {i}: {was:?} -> {now:?}"
            );
            assert_eq!(now.0, was.0, "no left edge moved");
        }
        let _ = std::fs::remove_file(path);
    });
}
