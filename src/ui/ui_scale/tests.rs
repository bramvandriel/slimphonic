use super::*;
use egui::{pos2, vec2, Rect, ViewportCommand as Cmd, ViewportId};

#[test]
fn a_step_is_offered_while_the_screen_holds_1024_by_600_points_at_it() {
    // The monitor in the system's points, and the largest step offered.
    for (monitor, largest) in [
        (vec2(2560.0, 1440.0), 200),
        (vec2(1920.0, 1080.0), 175),
        (vec2(1280.0, 720.0), 110),
        (vec2(1024.0, 768.0), 100),
    ] {
        for zoom in [0.9, 1.0, 1.5] {
            // egui's `monitor_size` already holds the zoom.
            let holds = |&s: &u16| offered(s, Some(monitor / zoom), zoom);
            assert_eq!(STEPS.into_iter().rfind(holds), Some(largest), "{monitor:?}");
        }
    }
}

/// One main-window frame, the window at `pos` and `size` pixels on a 1920 x 1080 screen;
/// the sizes and places it is sent.
fn frame(
    ctx: &egui::Context,
    pos: egui::Pos2,
    size: egui::Vec2,
    run: fn(&egui::Context),
) -> Vec<Cmd> {
    let zoom = ctx.zoom_factor();
    let mut input = egui::RawInput::default();
    let info = input.viewports.entry(ViewportId::ROOT).or_default();
    let top_left = (pos.to_vec2() / zoom).to_pos2();
    info.inner_rect = Some(Rect::from_min_size(top_left, size / zoom));
    info.outer_rect = info.inner_rect;
    info.monitor_size = Some(vec2(1920.0, 1080.0) / zoom);
    let out = crate::headless_frame::run_frame(ctx, input, |ui| run(ui.ctx()));
    let wanted = |c: &&Cmd| matches!(c, Cmd::InnerSize(_) | Cmd::OuterPosition(_));
    let commands = out.viewport_output[&ViewportId::ROOT].commands.iter();
    commands.filter(wanted).cloned().collect()
}

#[test]
fn a_pick_grows_only_a_main_window_it_leaves_under_1024_by_600() {
    // 1024 x 600 points at 150 %, held on the screen.
    let grown = vec![
        Cmd::InnerSize(vec2(1536.0, 900.0)),
        Cmd::OuterPosition(pos2(384.0, 180.0)),
    ];
    for (pos, size, expected) in [
        (pos2(0.0, 0.0), vec2(1600.0, 1000.0), vec![]),
        (pos2(600.0, 200.0), MAIN_SIZE, grown),
    ] {
        let ctx = egui::Context::default();
        frame(&ctx, pos, size, |_| {});
        assert_eq!(frame(&ctx, pos, size, |ctx| pick(ctx, 150)), expected);
        frame(&ctx, pos, size, |_| {});
        assert_eq!(ctx.zoom_factor(), 1.5);
    }
}

#[test]
fn a_saved_step_falls_back_and_resizes_only_where_the_screen_does_not_hold_it() {
    // (saved, the step it ends on, what is sent: the whole screen, in the points of 200 %).
    for (saved, step, expected) in [
        (150, 150, vec![]),
        (200, 175, vec![Cmd::InnerSize(vec2(960.0, 540.0))]),
    ] {
        let ctx = egui::Context::default();
        install(&ctx, saved);
        // In force before the first pass.
        assert_eq!(ctx.zoom_factor(), factor(saved));
        let mut sent = Vec::new();
        for _ in 0..3 {
            let size = MAIN_SIZE * factor(saved);
            sent.extend(frame(&ctx, pos2(0.0, 0.0), size, judge_saved));
        }
        assert_eq!((ctx.zoom_factor(), sent), (factor(step), expected));
    }
}

#[test]
fn the_saved_step_is_read_back() {
    crate::settings::with_temp_config_home(|| {
        let saved = crate::settings::save_ui_scale(150);
        assert_eq!(saved.map(|()| crate::settings::load_ui_scale()), Ok(150));
    });
}
