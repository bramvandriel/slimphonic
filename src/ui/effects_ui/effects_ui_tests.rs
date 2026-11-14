use super::*;
use crate::clap_host::PendingUndoEvent::*;

fn undo_depth_after(events: Vec<crate::clap_host::PendingUndoEvent>) -> usize {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    apply_undo_events(&mut app, events);
    app.undo.undo_stack.len()
}

#[test]
fn a_begin_and_its_change_made_make_one_undo_entry() {
    assert_eq!(undo_depth_after(vec![BeginChange, ChangeMade]), 1);
    assert_eq!(
        undo_depth_after(vec![BeginChange, ChangeMade, BeginChange, ChangeMade]),
        2,
        "one per pair"
    );
}

#[test]
fn a_change_made_without_a_begin_still_makes_one() {
    assert_eq!(undo_depth_after(vec![ChangeMade]), 1);
    assert_eq!(
        undo_depth_after(vec![BeginChange, ChangeMade, ChangeMade]),
        2
    );
}

#[test]
fn a_cancelled_pair_leaves_no_entry() {
    assert_eq!(undo_depth_after(vec![BeginChange, CancelChange]), 0);
    assert_eq!(undo_depth_after(vec![CancelChange]), 0, "nothing to pop");
}

/// A Reverb's Mix knob in the MIDI and audio effects pane, dragged through real frames: the pane is
/// the main window, so the drag is one app undo step (the main window's edit scope).
#[test]
fn a_drag_on_a_midi_and_audio_effects_knob_is_one_main_window_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_empty_instrument_track();
        let path = crate::plugin_library::bundled_clap("slimphonic_reverb", "reverb.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled plugin scans")
            .remove(0);
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(
            &chain.effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(info)),
        );
        app.select_track(idx);
        let slot = chain.effects.snapshot()[0].clone();
        let mix = &slot.controls[header_knob_index(&slot.controls).expect("a promoted knob")];
        let start = mix.value.get();
        let mut time = 1.0;
        let mut frames = |app: &mut SlimphonicApp, script: Vec<Vec<egui::Event>>| {
            for events in script {
                time += 0.05;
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
                    app.with_main_window_edits(&ui.ctx().clone(), |app| app.draw_bottom_panel(ui));
                });
            }
        };
        frames(&mut app, vec![vec![], vec![]]);
        let knob = ctx
            .data(|d| {
                d.get_temp::<Option<egui::Rect>>(egui::Id::new(EFFECT_SLOT_HEADER_KNOB_PROBE_ID))
            })
            .flatten()
            .expect("the pane drew the slot's knob")
            .center();
        let pointer = |pos: egui::Pos2, pressed: Option<bool>| {
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if let Some(pressed) = pressed {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            events
        };
        let depth = app.undo.undo_stack.len();
        let mut script = vec![pointer(knob, None), pointer(knob, Some(true))];
        for step in 1..=4 {
            script.push(pointer(knob + egui::vec2(0.0, 10.0 * step as f32), None));
        }
        script.push(pointer(knob + egui::vec2(0.0, 40.0), Some(false)));
        script.push(vec![]);
        script.push(vec![]);
        frames(&mut app, script);
        let dragged = mix.value.get();
        assert_ne!(dragged, start, "the drag moved the knob");
        assert_eq!(
            app.undo.undo_stack.len(),
            depth + 1,
            "one step for the drag"
        );
        assert_eq!(
            slot.param_undo.lock_ignore_poison().pushed(),
            0,
            "not the editor window's history"
        );

        app.undo();
        assert_eq!(
            mix.value.get(),
            start,
            "Ctrl+Z in the main window restores it"
        );
        app.redo();
        assert_eq!(mix.value.get(), dragged, "redo reapplies it");
    });
}
