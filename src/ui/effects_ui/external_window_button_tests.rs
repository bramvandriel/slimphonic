use super::*;
use crate::clap_host::fake_plugin::{fake_effect, FakeState};

fn fake_slot(floating_gui: bool) -> (Arc<FakeState>, Arc<effects::EffectSlot>) {
    let state = Arc::new(FakeState::default());
    if floating_gui {
        state.answers.lock_ignore_poison().push(c"clap.gui");
    }
    let (processor, controls) = fake_effect(state.clone(), "Fake");
    let slot = effects::EffectSlot::new(
        "Fake".to_string(),
        crate::plugin_source::PluginSource::Clap {
            path: "/nowhere/fake.clap".into(),
            plugin_id: "com.slimphonic.fake".to_string(),
        },
        controls,
        processor,
        None,
    );
    (state, slot)
}

/// One frame of the button with `events`; its rect when drawn.
fn frame(
    ctx: &egui::Context,
    slot: &effects::EffectSlot,
    events: Vec<egui::Event>,
) -> Option<egui::Rect> {
    let mut rect = None;
    let input = egui::RawInput {
        events,
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            rect = external_window_button(ctx, ui, &NativeGuiAccess(slot, None), "Fake");
        });
    });
    rect
}

fn click_at(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        },
    ]
}

/// A click opens the plugin's window; the plugin closing it itself turns
/// the button off (the next frame does not show it again), and a second
/// click opens it once more.
#[test]
fn the_button_opens_the_window_and_follows_the_plugin_closing_it() {
    let ctx = crate::fonts::context();
    let (state, slot) = fake_slot(true);
    let rect = frame(&ctx, &slot, vec![]).expect("the button is drawn");
    assert!(state.take_gui_calls().is_empty(), "closed until clicked");

    frame(&ctx, &slot, click_at(rect.center(), true));
    frame(&ctx, &slot, click_at(rect.center(), false));
    assert_eq!(
        state.take_gui_calls(),
        ["create floating", "scale", "title Fake", "show"]
    );
    frame(&ctx, &slot, vec![]);
    assert!(state.take_gui_calls().is_empty(), "stays shown");

    state.close_gui(false);
    frame(&ctx, &slot, vec![]);
    frame(&ctx, &slot, vec![]);
    assert!(
        state.take_gui_calls().is_empty(),
        "closed by the plugin: not shown again"
    );

    frame(&ctx, &slot, click_at(rect.center(), true));
    frame(&ctx, &slot, click_at(rect.center(), false));
    assert_eq!(state.take_gui_calls(), ["show"]);
    assert!(slot.with_native_gui_mut(|g| g.external_window_visible()) == Some(true));
}

/// No button for a plugin that has no window of its own.
#[test]
fn no_button_without_an_external_window() {
    let ctx = crate::fonts::context();
    let (_, slot) = fake_slot(false);
    assert_eq!(frame(&ctx, &slot, vec![]), None);
}
