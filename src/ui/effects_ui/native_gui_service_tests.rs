use super::*;
use crate::ui::pace::repaint_delay_for;
use std::time::Duration;

/// A plugin timer 20 ms out gets its frame 20 ms out, not "now": egui
/// subtracts its predicted frame time from every delayed repaint.
#[test]
fn a_timer_wait_survives_egui_bringing_the_repaint_forward() {
    let predicted_dt = 1.0 / 60.0;
    let wait = Duration::from_millis(20);
    let asked = repaint_delay_for(wait, predicted_dt);
    let egui_waits = asked.saturating_sub(Duration::try_from_secs_f32(predicted_dt).unwrap());
    assert_eq!(egui_waits, wait);
    // The old fixed 16 ms request became an immediate repaint.
    assert_eq!(
        Duration::from_millis(16)
            .saturating_sub(Duration::try_from_secs_f32(predicted_dt).unwrap()),
        Duration::ZERO
    );
}

/// X11 sizes are physical pixels and the wrapper divides by the scale
/// exactly once, whatever `set_scale` told the plugin.
#[test]
fn wrapper_size_divides_a_physical_native_size_by_the_scale_once() {
    let at_two = wrapper_size_for_native((1000, 600), 2.0);
    let size = |x, y| wrapper_window_size(egui::vec2(x, y), MIN_WRAPPER_WIDTH);
    assert_eq!(at_two, size(500.0, 300.0));
    let at_one = wrapper_size_for_native((1000, 600), 1.0);
    assert_eq!(at_one, size(1000.0, 600.0));
}

/// A plugin that resizes itself after `create` (Vital and Surge do, right
/// after embedding) gets the same window as the first open: GUI plus
/// bar plus both margins, not the bar alone.
#[test]
fn a_plugin_initiated_resize_gets_the_same_window_as_the_first_open() {
    for ppp in [1.0, 1.5, 2.0] {
        for native in [(1572, 921), (260, 180), (1000, 600)] {
            let first = wrapper_size_for_native(native, ppp);
            assert_eq!(capped_wrapper_size(native, None, ppp), first);
            assert_eq!(capped_wrapper_size(native, Some((9999, 9999)), ppp), first);
            let content = egui::vec2(native.0 as f32 / ppp, native.1 as f32 / ppp);
            // Narrower than the bar needs, the window is the bar's width (`MIN_WRAPPER_WIDTH`).
            assert_eq!(
                first,
                egui::vec2(
                    (content.x + 2.0 * CENTRAL_PANEL_MARGIN).max(MIN_WRAPPER_WIDTH),
                    content.y + WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN
                )
            );
        }
    }
}

/// Surge XT's own report (2396x1493 px at 1.5x) on a 1706x960 point
/// monitor: the window used to be taller than the screen.
#[test]
fn an_oversized_gui_is_capped_to_the_monitors_share() {
    let monitor = egui::vec2(1706.0, 960.0);
    let ppp = 1.5;
    let max = max_native_size_on(monitor, ppp);
    let window = capped_wrapper_size((2396, 1493), Some(max), ppp);
    assert!(
        window.x <= monitor.x * MAX_WRAPPER_SCREEN_SHARE + 0.01,
        "{window:?}"
    );
    assert!(
        window.y <= monitor.y * MAX_WRAPPER_SCREEN_SHARE + 0.01,
        "{window:?}"
    );
    // The cap binds on the tighter axis and is used fully.
    assert!(
        window.y >= monitor.y * MAX_WRAPPER_SCREEN_SHARE - 1.0,
        "{window:?}"
    );
    // A GUI that fits is left alone.
    assert_eq!(
        capped_wrapper_size((1572, 921), Some(max), ppp),
        wrapper_size_for_native((1572, 921), ppp)
    );
}

/// A viewport command asks for a repaint of its viewport, so sending
/// one every frame is a repaint loop; the wrapper and the main window
/// send theirs only on a change.
#[test]
fn a_viewport_command_requests_a_repaint() {
    let ctx = crate::fonts::context();
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        let ctx = &ui.ctx().clone();
        ctx.send_viewport_cmd(egui::ViewportCommand::Title("x".into()));
    });
    assert!(ctx.has_requested_repaint());
}

/// The viewport commands one frame of `fit_window_on_change` sent.
fn fit_commands(
    ctx: &egui::Context,
    resize: PanelResize,
    content: egui::Vec2,
) -> Vec<egui::ViewportCommand> {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(600.0, 600.0),
        )),
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(ctx, input, |ui| {
        fit_window_on_change(ui, "test_fit", 7, content, resize, MIN_WRAPPER_WIDTH);
    });
    out.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .clone()
}

#[test]
fn an_effect_window_resizes_when_its_measured_height_changes_and_not_otherwise() {
    let ctx = crate::fonts::context();
    let first = fit_commands(&ctx, PanelResize::Fixed, egui::vec2(500.0, 300.0));
    assert_eq!(
        first,
        vec![egui::ViewportCommand::InnerSize(wrapper_window_size(
            egui::vec2(500.0, 300.0),
            MIN_WRAPPER_WIDTH
        ))]
    );
    assert!(fit_commands(&ctx, PanelResize::Fixed, egui::vec2(500.0, 300.0)).is_empty());
    assert_eq!(
        fit_commands(&ctx, PanelResize::Fixed, egui::vec2(500.0, 200.0)).len(),
        1
    );
}

#[test]
fn a_width_only_window_gets_new_height_limits_after_a_fold() {
    let ctx = crate::fonts::context();
    fit_commands(&ctx, PanelResize::Width, egui::vec2(500.0, 300.0));
    let size = wrapper_window_size(egui::vec2(500.0, 120.0), MIN_WRAPPER_WIDTH);
    assert_eq!(
        fit_commands(&ctx, PanelResize::Width, egui::vec2(500.0, 120.0)),
        vec![
            egui::ViewportCommand::MinInnerSize(size),
            egui::ViewportCommand::MaxInnerSize(egui::vec2(MAX_WRAPPER_WIDTH, size.y)),
            egui::ViewportCommand::InnerSize(size),
        ]
    );
}

#[test]
fn growing_sends_the_maximum_first_and_shrinking_the_minimum_first() {
    let ctx = crate::fonts::context();
    fit_commands(&ctx, PanelResize::Width, egui::vec2(500.0, 120.0));
    let grown = fit_commands(&ctx, PanelResize::Width, egui::vec2(500.0, 300.0));
    assert!(matches!(grown[0], egui::ViewportCommand::MaxInnerSize(_)));
    assert!(matches!(grown[1], egui::ViewportCommand::MinInnerSize(_)));
    let shrunk = fit_commands(&ctx, PanelResize::Width, egui::vec2(500.0, 120.0));
    assert!(matches!(shrunk[0], egui::ViewportCommand::MinInnerSize(_)));
    assert!(matches!(shrunk[1], egui::ViewportCommand::MaxInnerSize(_)));
}

/// Docking finds a wrapper by its WM_CLASS; egui-winit drops `with_app_id`, on X11 too,
/// unless its `wayland` feature is on.
#[cfg(target_os = "linux")]
#[test]
fn a_wrapper_window_is_created_with_the_class_docking_looks_for() {
    let id = egui::ViewportId::from_hash_of("wrapper");
    let attributes = egui_winit::create_winit_window_attributes(
        &egui::Context::default(),
        plugin_wrapper_builder(id, "Plugin"),
    );
    assert!(format!("{attributes:?}").contains(&crate::embedded_gui::wrapper_app_id(id)));
}
