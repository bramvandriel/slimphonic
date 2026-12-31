use super::knob_gesture_tests::{button, drag, rect_of, run, LEFT};
use super::tutorial_picture::near_and_held;
use super::*;
use crate::app_state::Fade;
use crate::platform::camera::{test_source, Failure, State};
use crate::ui::panel_probe::walk;
use crate::InstrumentKind;
use std::time::{Duration, Instant};

/// Waits until the app's camera has a picture newer than `number`.
fn wait_for_picture(app: &SlimphonicApp, number: u64) -> u64 {
    let start = Instant::now();
    loop {
        match app.tutorial.latest() {
            Some(picture) if picture.number > number => return picture.number,
            _ => assert!(start.elapsed() < Duration::from_secs(5), "no picture"),
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A Bus track (selected, its cable to Master drawn), the mode off or on with a first picture.
fn rig(on: bool) -> (egui::Context, SlimphonicApp) {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.add_track(InstrumentKind::Bus);
    app.select_track(0);
    if on {
        app.tutorial.show(test_source::bars(|| {}));
        wait_for_picture(&app, 0);
    }
    for k in 0..3 {
        run(&mut app, &ctx, k as f64 * 0.01, Vec::new());
    }
    (ctx, app)
}

fn master_pane(ctx: &egui::Context) -> egui::Rect {
    ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(MASTER_PANE_PROBE_ID)))
        .expect("the pane was drawn")
}

/// The picture's rect in a frame's shapes, if it was painted.
fn picture_in(app: &SlimphonicApp, out: &egui::FullOutput) -> Option<egui::Rect> {
    let id = app.tutorial.texture_id()?;
    let mut found = None;
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut |shape| {
            if shape.texture_id() == id {
                found = Some(shape.visual_bounding_rect());
            }
        });
    }
    found
}

#[test]
fn the_column_is_wider_and_the_picture_fills_the_master_part_while_the_mode_is_on() {
    let (ctx, mut app) = rig(false);
    let off = master_pane(&ctx).width();
    app.tutorial.show(test_source::bars(|| {}));
    wait_for_picture(&app, 0);
    run(&mut app, &ctx, 1.0, Vec::new());
    let out = run(&mut app, &ctx, 1.1, Vec::new());
    let pane = master_pane(&ctx);
    assert_eq!(pane.width() - off, 120.0);
    let picture = picture_in(&app, &out).expect("painted");
    assert_eq!(picture.width(), pane.width() + 16.0, "the margin too");
    assert!((180.0..=195.0).contains(&picture.height()), "{picture:?}");
    app.tutorial.switch_off();
    run(&mut app, &ctx, 1.2, Vec::new());
    assert_eq!(master_pane(&ctx).width(), off);
}

#[test]
fn a_click_and_a_knob_drag_reach_the_master_under_the_picture() {
    let results = [false, true].map(|on| {
        let (ctx, mut app) = rig(on);
        // The first press meets the picture still whole: nothing has faded yet.
        let knob = rect_of(&ctx, egui::Id::new("master_vol")).center();
        drag(&mut app, &ctx, 1.0, knob, 8);
        let beside = master_pane(&ctx).left_top() + egui::vec2(2.0, 20.0);
        let press = vec![
            egui::Event::PointerMoved(beside),
            button(beside, true, LEFT),
        ];
        run(&mut app, &ctx, 3.0, press);
        run(&mut app, &ctx, 3.05, vec![button(beside, false, LEFT)]);
        assert!(matches!(app.selection, crate::Selection::Master), "{on}");
        app.master_volume
    });
    assert_ne!(results[0], crate::DEFAULT_VOLUME);
    assert_eq!(results[0], results[1]);
}

/// Frames every 20 ms from `from` to `to`; returns the last opacity.
fn fade_to(fade: &mut Fade, from: f64, to: f64, near: bool, held: bool) -> f32 {
    let frames = ((to - from) / 0.02).round() as u32;
    (0..=frames)
        .map(|k| fade.step(from + f64::from(k) * 0.02, near, held))
        .last()
        .unwrap()
}

#[test]
fn the_picture_goes_when_the_pointer_or_a_drag_is_there_and_returns_after_a_second() {
    let picture = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(260.0, 190.0));
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 600.0));
    let (inside, close) = (
        Some(egui::pos2(200.0, 200.0)),
        Some(egui::pos2(61.0, 200.0)),
    );
    let far = Some(egui::pos2(59.0, 200.0));
    // (pointer, press origin, carried cable) and whether the picture stays away.
    let cases = [
        ("over it", inside, None, false, true),
        ("39 points off", close, None, false, true),
        ("41 points off", far, None, false, false),
        ("a drag from it that left", far, inside, false, true),
        ("a drag from elsewhere", far, far, false, false),
        ("a carried cable", far, None, true, true),
        ("no pointer", None, None, false, false),
        (
            "outside the window",
            Some(egui::pos2(370.0, 200.0)),
            None,
            false,
            false,
        ),
    ];
    for (name, pointer, press, cable, away) in cases {
        let (near, held) = near_and_held(picture, window, pointer, press, cable);
        assert_eq!(near || held, away, "{name}");
    }

    for (near, held) in [(true, false), (false, true)] {
        let mut fade = Fade::default();
        assert_eq!(fade.step(10.0, false, false), 1.0);
        assert!((fade.step(10.05, near, held) - 0.75).abs() < 1e-6);
        assert_eq!(fade_to(&mut fade, 10.07, 10.25, near, held), 0.0);
        assert_eq!(fade_to(&mut fade, 10.27, 12.0, near, held), 0.0);
        assert_eq!(fade.next_frame_in(12.0), None, "at rest while there");
        // Away from 12.02: nothing for a second, then back in 0.2 s.
        assert_eq!(fade_to(&mut fade, 12.02, 13.0, false, false), 0.0);
        assert!((fade.next_frame_in(13.0).unwrap() - 0.02).abs() < 1e-6);
        let part = fade_to(&mut fade, 13.04, 13.1, false, false);
        assert!(part > 0.0 && part < 1.0, "{part}");
        assert_eq!(fade_to(&mut fade, 13.12, 13.3, false, false), 1.0);
        assert_eq!(fade.next_frame_in(13.3), None, "at rest while shown");
    }
}

#[test]
fn a_picture_is_uploaded_only_when_new_due_and_seen() {
    let (ctx, mut app) = rig(true);
    let uploaded = |app: &SlimphonicApp, out: &egui::FullOutput| {
        let id = app.tutorial.texture_id().expect("a texture");
        out.textures_delta.set.iter().any(|(t, _)| *t == id)
    };
    let number = wait_for_picture(&app, app.tutorial.uploaded_number());
    let out = run(&mut app, &ctx, 1.0, Vec::new());
    assert!(uploaded(&app, &out), "a new picture");
    wait_for_picture(&app, number);
    let out = run(&mut app, &ctx, 1.02, Vec::new());
    assert!(!uploaded(&app, &out), "not 20 ms after the last");
    let out = run(&mut app, &ctx, 1.06, Vec::new());
    assert!(uploaded(&app, &out), "20 a second");

    let over = master_pane(&ctx).center();
    run(&mut app, &ctx, 2.0, vec![egui::Event::PointerMoved(over)]);
    for k in 1..=6 {
        run(&mut app, &ctx, 2.0 + f64::from(k) * 0.05, Vec::new());
    }
    wait_for_picture(&app, app.tutorial.uploaded_number());
    let out = run(&mut app, &ctx, 3.0, Vec::new());
    assert!(picture_in(&app, &out).is_none(), "faded out");
    assert!(!uploaded(&app, &out), "nothing while faded out");
}

/// The lowest clip edge of the cables' plug nubs.
fn cable_bottom(app: &mut SlimphonicApp, ctx: &egui::Context, time: f64) -> f32 {
    let out = run(app, ctx, time, Vec::new());
    let mut bottom = None;
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut |shape| {
            if matches!(shape, egui::Shape::Circle(c) if c.radius == KNOB_SIZE * 0.12) {
                bottom = Some(clipped.clip_rect.bottom());
            }
        });
    }
    bottom.expect("a cable was drawn")
}

#[test]
fn cables_stop_at_the_picture_while_it_shows() {
    let (ctx, mut app) = rig(true);
    let top = master_pane(&ctx).top() - 8.0;
    assert_eq!(cable_bottom(&mut app, &ctx, 1.0), top);
    let over = master_pane(&ctx).center();
    run(&mut app, &ctx, 2.0, vec![egui::Event::PointerMoved(over)]);
    for k in 1..=5 {
        run(&mut app, &ctx, 2.0 + f64::from(k) * 0.05, Vec::new());
    }
    assert_eq!(cable_bottom(&mut app, &ctx, 3.0), 800.0);
}

#[test]
fn a_camera_that_fails_leaves_the_column_wide_and_says_why_once() {
    let words = "the driver's words";
    for (why, line) in [
        (Failure::Busy, "used by another program"),
        (Failure::NoSuchCamera, "not found"),
        (Failure::Refused, "the system does not allow it"),
        (Failure::Unplugged, "unplugged"),
        (Failure::Broken(words.into()), words),
    ] {
        let (ctx, mut app) = rig(false);
        let (camera, _closed) = test_source::failing(0, why.clone(), || {});
        let start = Instant::now();
        while camera.state() != State::Failed(why.clone()) {
            assert!(start.elapsed() < Duration::from_secs(5));
        }
        app.tutorial.show(camera);
        assert_eq!(app.tutorial.take_failure(), Some(format!("Webcam: {line}")));
        assert_eq!(app.tutorial.take_failure(), None);
        let out = run(&mut app, &ctx, 1.0, Vec::new());
        assert!(picture_in(&app, &out).is_none());
        assert_eq!(app.tutorial.mixer_width(), 260.0);
    }
}
