use super::*;
use crate::clap_host::fake_plugin::{fake_effect, fake_instrument, FakeState};

fn fake_source() -> crate::plugin_source::PluginSource {
    crate::plugin_source::PluginSource::Clap {
        path: "/nowhere/fake.clap".into(),
        plugin_id: "com.slimphonic.fake".to_string(),
    }
}

fn effect_app() -> SlimphonicApp {
    let (processor, controls) = fake_effect(Arc::new(FakeState::default()), "Fake");
    let slot =
        effects::EffectSlot::new("Fake".to_string(), fake_source(), controls, processor, None);
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let bus = app.add_track(crate::InstrumentKind::Bus);
    app.tracks[bus]
        .track
        .effects
        .edit(|chain| chain.push(slot.clone()));
    slot.show_editor.store(true, Ordering::Relaxed);
    app
}

fn instrument_app() -> SlimphonicApp {
    let (instrument, controls) = fake_instrument(Arc::new(FakeState::default()), "Fake", 64);
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = app.add_empty_instrument_track();
    let track = &mut app.tracks[idx];
    track.track.set_instrument(Some(instrument));
    track.slot = InstrumentSlot::Plugin(Arc::new(InstrumentHandle {
        source: fake_source(),
        display_name: "Fake".to_string(),
        controls,
        sample_path: std::sync::Mutex::new(None),
    }));
    track.view.show_editor = true;
    app
}

/// One frame; the visibility commands it carried (embedded wrapper viewports report
/// theirs with the root's).
fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    modal: bool,
    effect: bool,
) -> Vec<egui::ViewportCommand> {
    let input = egui::RawInput {
        time: Some(1.0),
        ..Default::default()
    };
    let out = ctx.run(input, |ctx| {
        app.any_gui_destroyed_at = Some(1.0);
        if modal {
            super::super::window_placement::note_modal_dialog(ctx);
        }
        if effect {
            let _ = app.draw_effect_windows(ctx);
        } else {
            app.draw_instrument_windows(ctx);
        }
    });
    out.viewport_output
        .values()
        .flat_map(|v| v.commands.iter().cloned())
        .filter(|c| matches!(c, egui::ViewportCommand::Visible(_)))
        .collect()
}

fn check(effect: bool) {
    let ctx = crate::fonts::context();
    let mut app = if effect {
        effect_app()
    } else {
        instrument_app()
    };
    let shown = egui::ViewportCommand::Visible(true);
    let hidden = egui::ViewportCommand::Visible(false);
    frame(&mut app, &ctx, false, effect);
    assert!(frame(&mut app, &ctx, false, effect).is_empty());
    assert_eq!(frame(&mut app, &ctx, true, effect), vec![hidden]);
    assert!(frame(&mut app, &ctx, true, effect).is_empty());
    let mut after = Vec::new();
    for _ in 0..3 {
        after.extend(frame(&mut app, &ctx, false, effect));
    }
    assert_eq!(after, vec![shown], "shown again once, without a Focus");
}

#[test]
fn an_instrument_wrapper_hides_for_a_modal_dialog_and_returns_once() {
    check(false);
}

#[test]
fn an_effect_wrapper_hides_for_a_modal_dialog_and_returns_once() {
    check(true);
}

#[test]
fn a_modal_hide_does_not_start_the_hidden_editor_destroy_clock() {
    let ctx = crate::fonts::context();
    let mut app = instrument_app();
    frame(&mut app, &ctx, false, false);
    frame(&mut app, &ctx, true, false);
    frame(&mut app, &ctx, true, false);
    assert_eq!(app.tracks[0].view.gui_hidden_since, None);
    assert!(app.tracks[0].view.show_editor);
}
