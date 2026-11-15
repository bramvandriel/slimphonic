use super::*;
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
    let at_two = wrapper_size_for_native((1000, 600), 2.0, false);
    assert_eq!(at_two, wrapper_window_size(egui::vec2(500.0, 300.0), false));
    let at_one = wrapper_size_for_native((1000, 600), 1.0, false);
    assert_eq!(
        at_one,
        wrapper_window_size(egui::vec2(1000.0, 600.0), false)
    );
}

/// A plugin that resizes itself after `create` (Vital and Surge do, right
/// after embedding) gets the same window as the first open: GUI plus
/// bar plus both margins, not the bar alone.
#[test]
fn a_plugin_initiated_resize_gets_the_same_window_as_the_first_open() {
    for (ppp, shows_latch) in [1.0, 1.5, 2.0]
        .into_iter()
        .flat_map(|ppp| [(ppp, false), (ppp, true)])
    {
        for native in [(1572, 921), (260, 180), (1000, 600)] {
            let first = wrapper_size_for_native(native, ppp, shows_latch);
            assert_eq!(capped_wrapper_size(native, None, ppp, shows_latch), first);
            assert_eq!(
                capped_wrapper_size(native, Some((9999, 9999)), ppp, shows_latch),
                first
            );
            let content = egui::vec2(native.0 as f32 / ppp, native.1 as f32 / ppp);
            // Narrower than the bar needs, the window is the bar's width (`min_wrapper_width`).
            assert_eq!(
                first,
                egui::vec2(
                    (content.x + 2.0 * CENTRAL_PANEL_MARGIN).max(min_wrapper_width(shows_latch)),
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
    let window = capped_wrapper_size((2396, 1493), Some(max), ppp, false);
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
        capped_wrapper_size((1572, 921), Some(max), ppp, false),
        wrapper_size_for_native((1572, 921), ppp, false)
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
