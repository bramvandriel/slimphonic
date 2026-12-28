//! The welcome screen on a headless screen: it fits, its buttons, what closes it.

use super::*;
use crate::audio_backend::fake::{FakeBackend, FakeDriver, FakeInputBackend};
use crate::controls::{with_scheme, Controls, Modifier, Preset};
use crate::ui::widgets::modal_tests::{button, key, Screen};
use WelcomeAction::*;

fn full() -> WelcomeDialog {
    WelcomeDialog {
        show_at_start: true,
        demo: Some("demo/First Song.slimphonic".into()),
        templates: vec!["templates/Trap.slimphonic".into()],
        sound: Some("Speakers".into()),
        input: FakeInputBackend::new(&[("Microphone", 1)]).default_source(),
        recording: None,
        pack_arrived: false,
        keys: HeldKeys::default(),
        practice: Practice::default(),
        topic: AROUND,
        slide: None,
        topic_height: 0.0,
        quiet_since: Some(f64::MAX),
    }
}

/// An app with the fake output and one mono microphone, the welcome screen open on `Screen`.
fn mic_rig() -> (SlimphonicApp, FakeDriver, Arc<FakeInputBackend>, Screen) {
    let (output, driver) = FakeBackend::new((48_000, 48_000));
    let mic = FakeInputBackend::new(&[("Microphone", 1)]);
    let mut app = SlimphonicApp::for_test();
    app.audio = Some(crate::audio::AudioEngine::with_backend(Box::new(output)).unwrap());
    app.input_state.backend_override = Some(mic.clone());
    app.open_welcome();
    (app, driver, mic, Screen::new())
}

/// Presses the microphone's Test and captures its first block and 3 s of `level`, the device on
/// the output's clock (as JACK's) when `first_frame` is given.
fn record(
    app: &mut SlimphonicApp,
    mic: &FakeInputBackend,
    screen: &Screen,
    level: f32,
    first_frame: Option<u64>,
) {
    let mut draw = |ui: &mut egui::Ui| app.draw_welcome(ui.ctx());
    screen.settle(&mut draw);
    screen.click_text(texts::text("welcome.test"), &mut draw);
    for block in 0..=300 {
        let raw = [level; 480];
        assert!(match first_frame {
            Some(first) => mic.pump_on_output_clock("Microphone", &raw, first + block * 480),
            None => mic.pump("Microphone", &raw, block * 10_000_000, 0),
        });
        if block == 0 {
            screen.frame(Vec::new(), &mut draw);
        }
    }
}

fn now(pack: Option<StarterPackView>) -> Now {
    Now {
        pack,
        ended: None,
        catalogue: true,
        asking: false,
        layout: KeyboardLayout::default(),
    }
}

const PACK: Option<StarterPackView> = Some(StarterPackView::Idle { size: 94_000_000 });

/// The texts painted whole, inside their clip and the screen, with their places; and the faces
/// as high as a button.
fn painted(
    screen: &Screen,
    draw: &mut dyn FnMut(&mut egui::Ui),
) -> (Vec<(String, egui::Rect)>, Vec<egui::Rect>) {
    screen.settle(draw);
    let out = screen.frame(Vec::new(), draw);
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, screen.size);
    let (mut texts, mut faces) = (Vec::new(), Vec::new());
    for clipped in &out.shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| match shape {
            egui::Shape::Text(t) => {
                let rect = t.galley.rect.translate(t.pos.to_vec2());
                if window.contains_rect(rect) && clipped.clip_rect.contains_rect(rect) {
                    texts.push((t.galley.text().to_string(), rect));
                }
            }
            egui::Shape::Rect(r) if r.rect.height() == PILL_HEIGHT => faces.push(r.rect),
            _ => {}
        });
    }
    (texts, faces)
}

fn shown(screen: &Screen, draw: &mut dyn FnMut(&mut egui::Ui)) -> Vec<String> {
    painted(screen, draw).0.into_iter().map(|t| t.0).collect()
}

fn has(shown: &[String], key: &str) -> bool {
    shown.iter().any(|t| t == texts::text(key))
}

#[test]
fn the_steps_show_without_a_scroll_at_720_and_title_and_foot_stay_at_1024_by_600() {
    let (mut dialog, now) = (full(), now(PACK));
    let mut draw = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &mut dialog, &now));
    let texts = shown(&Screen::sized(egui::vec2(1280.0, 720.0)), &mut draw);
    assert!(has(&texts, "welcome.title") && has(&texts, "welcome.close"));
    assert!(STEPS.iter().all(|key| has(&texts, key)), "{texts:?}");
    let texts = shown(&Screen::sized(egui::vec2(1024.0, 600.0)), &mut draw);
    assert!(has(&texts, "welcome.title") && has(&texts, "welcome.close"));
    assert!(has(&texts, "welcome.show_at_start"), "{texts:?}");
}

#[test]
fn the_steps_read_down_the_first_column_and_then_the_second() {
    let (mut dialog, screen) = (full(), Screen::sized(egui::vec2(1280.0, 900.0)));
    let mut draw = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &mut dialog, &now(PACK)));
    let texts = painted(&screen, &mut draw).0;
    let find = |key| texts.iter().find(|t| t.0 == texts::text(key));
    let [a, b, c, d, e, f] = STEPS.map(|key| find(key).unwrap().1.min);
    assert!(a.x < d.x && a.y < b.y && b.y < c.y);
    assert_eq!([a.y, b.y, c.y], [d.y, e.y, f.y]);
    assert_eq!([a.x, a.x, d.x, d.x], [b.x, c.x, e.x, f.x]);
}

#[test]
fn every_button_has_one_width() {
    let mut widths = Vec::new();
    for (pack, input, buttons) in [(PACK, full().input, 8), (None, None, 6)] {
        let mut dialog = WelcomeDialog { input, ..full() };
        let mut draw = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &mut dialog, &now(pack)));
        let (texts, faces) = painted(&Screen::new(), &mut draw);
        let names = BUTTONS.map(texts::text);
        let is_button = |t: &str| t == texts::text("welcome.choose") || names.contains(&t);
        let labels: Vec<_> = texts.iter().filter(|t| is_button(&t.0)).collect();
        assert_eq!(labels.len(), buttons, "{labels:?}");
        for (text, at) in labels {
            let face = faces.iter().find(|f| f.contains(at.center()));
            widths.push(face.unwrap_or_else(|| panic!("no face: {text}")).width());
        }
    }
    assert!(widths.iter().all(|w| *w == widths[0]), "{widths:?}");
}

#[test]
fn the_practice_grid_shows_five_bare_rows_with_air_and_the_knob_level_with_them() {
    let (mut dialog, screen) = (full(), Screen::sized(egui::vec2(1280.0, 900.0)));
    dialog.topic = CREATE;
    let mut show = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &mut dialog, &now(PACK)));
    let texts = painted(&screen, &mut show).0;
    let at = |start: &str| texts.iter().find(|t| t.0.starts_with(start)).unwrap().1;
    let (knob_text, notes_text) = (at("Drag to turn"), at("Drag a note"));
    assert_eq!(knob_text.top(), notes_text.top());
    // The rows the grid's clip shows whole, as wide as the column: no key column.
    let width = WIDTH - MAP_WIDTH - GAP;
    let mut rows = Vec::new();
    for clipped in &screen.frame(Vec::new(), &mut show).shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| match shape {
            egui::Shape::Rect(r)
                if r.rect.size() == egui::vec2(width, 14.0)
                    && clipped.clip_rect.contains_rect(r.rect) =>
            {
                rows.push(r.rect)
            }
            _ => {}
        });
    }
    assert_eq!(rows.len(), 5, "{rows:?}");
    let grid = rows.iter().fold(rows[0], |all, row| all.union(*row));
    let knob = screen.ctx.read_response(egui::Id::new(PRACTICE_KNOB));
    let knob = knob.unwrap().rect;
    assert!((knob.center().y - grid.center().y).abs() <= 1.0, "{knob:?}");
    let space = at(texts::text("welcome.practice_space"));
    assert!((grid.top() - notes_text.bottom() - PRACTICE_AIR).abs() <= 1.0);
    assert!((space.top() - grid.bottom() - PRACTICE_AIR).abs() <= 1.0);
}

fn turn_to(app: &mut SlimphonicApp, topic: usize) {
    app.dialogs.welcome.as_mut().unwrap().topic = topic;
}

#[test]
fn each_tab_triangle_and_arrow_key_shows_its_topic_and_nothing_under_them_moves() {
    let (screen, mut dialog) = (Screen::sized(egui::vec2(1280.0, 900.0)), full());
    let tab = |i: usize| Ok(texts::text(TOPICS[i]));
    let (left, right) = (Err(egui::Key::ArrowLeft), Err(egui::Key::ArrowRight));
    let (previous, next) = (Ok(icons::PREVIOUS), Ok(icons::NEXT));
    let marks = [STEPS[0], "welcome.practice_space", "welcome.keyboard"];
    let mut under = None;
    for (step, (act, topic)) in [
        (left, AROUND),
        (next, CREATE),
        (right, NOTES),
        (next, NOTES),
        (previous, CREATE),
        (left, AROUND),
        (tab(NOTES), NOTES),
        (tab(AROUND), AROUND),
        (tab(CREATE), CREATE),
    ]
    .into_iter()
    .enumerate()
    {
        let mut show = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &mut dialog, &now(PACK)));
        screen.settle(&mut show);
        match act {
            Ok(label) => screen.click_text(label, &mut show),
            Err(arrow) => drop(screen.frame(vec![key(arrow)], &mut show)),
        }
        (0..20).for_each(|_| drop(screen.frame(Vec::new(), &mut show)));
        let texts = shown(&screen, &mut show);
        let at = ["welcome.new_here", "welcome.close"]
            .map(|key| screen.centre_of(texts::text(key), &mut show));
        assert_eq!(*under.get_or_insert(at), at, "step {step}");
        assert_eq!(dialog.topic, topic, "step {step}");
        let there = marks.map(|key| has(&texts, key));
        assert_eq!(there, [0, 1, 2].map(|i| i == topic), "step {step}");
    }
    // The knob's value box keeps the arrows.
    let knob = egui::Id::new(PRACTICE_KNOB);
    screen
        .ctx
        .data_mut(|d| d.insert_temp(knob.with("editing"), true));
    let mut show = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &mut dialog, &now(PACK)));
    screen.frame(vec![key(egui::Key::ArrowRight)], &mut show);
    assert_eq!(dialog.topic, CREATE);
}

#[test]
fn space_and_letters_act_only_on_their_own_topic_and_leaving_stops_both() {
    crate::settings::with_temp_config_home(|| {
        for topic in [AROUND, CREATE, NOTES] {
            let (mut app, _driver, _mic, screen) = mic_rig();
            turn_to(&mut app, topic);
            let keys = |app: &mut SlimphonicApp, down| {
                let events = [egui::Key::Space, egui::Key::A].map(|k| physical(k, down));
                screen.frame(events.into(), &mut |ui| app.draw_welcome(ui.ctx()));
                let dialog = app.dialogs.welcome.as_ref().unwrap();
                let playing = dialog.practice.playing.is_some();
                (playing, dialog.keys.sounding() != 0)
            };
            let texts = shown(&screen, &mut |ui| app.draw_welcome(ui.ctx())).concat();
            assert!(topic != NOTES || texts.contains("(D minor)"), "{texts}");
            let own = (topic == CREATE, topic == NOTES);
            assert_eq!(keys(&mut app, true), own, "{topic}");
            let time = screen.ctx.input(|i| i.time);
            let dialog = app.dialogs.welcome.as_mut().unwrap();
            dialog.show_topic((topic + 1) % TOPICS.len(), time);
            assert!(dialog.practice.playing.is_none() && dialog.keys.sounding() == 0);
            keys(&mut app, false);
            assert_eq!(keys(&mut app, true), (false, false), "{topic}: sliding");
        }
    });
}

#[test]
fn the_first_topic_nudges_after_ten_idle_seconds_until_the_topic_changes() {
    let (ctx, mut dialog) = (egui::Context::default(), full());
    let frame = |dialog: &mut WelcomeDialog, time, asking, events| {
        let input = egui::RawInput {
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut shown = [(0, 0.0); 2];
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            shown = offsets(ui, dialog, asking);
        });
        let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        (shown, delay.as_secs_f64())
    };
    let delay = [0.0, 0.1, 0.2, 1.0].map(|time| frame(&mut dialog, time, false, vec![]).1)[3];
    assert!(delay > 8.0, "no frames while idle: {delay}");
    let input = vec![egui::Event::PointerMoved(egui::pos2(5.0, 5.0))];
    for (time, asking, events, aside) in [
        (9.9, false, vec![], false),
        (10.25, false, vec![], true),
        (10.6, false, vec![], false),
        (15.0, false, input, false),
        (20.85, false, vec![], false),
        (24.9, true, vec![], false),
        (25.25, false, vec![], false),
    ] {
        let by = if aside { NUDGE } else { 0.0 };
        let shown = frame(&mut dialog, time, asking, events).0;
        assert_eq!(shown, [(AROUND, -by), (CREATE, WIDTH - by)], "{time}");
    }
    // Another topic and back: no more, at the time the next nudge was due.
    dialog.show_topic(CREATE, 30.0);
    dialog.show_topic(AROUND, 31.0);
    frame(&mut dialog, 32.0, false, vec![]);
    let shown = frame(&mut dialog, 35.15, false, vec![]).0;
    assert_eq!(shown[0], (AROUND, 0.0), "after a change");
}

#[test]
fn each_button_gives_its_action() {
    let downloading = Some(StarterPackView::Downloading { done: 1, size: 2 });
    let no_input = || WelcomeDialog {
        input: None,
        ..full()
    };
    let mut silent = WelcomeDialog {
        sound: None,
        ..no_input()
    };
    let texts_of = |dialog: &mut WelcomeDialog| {
        let mut draw = |ui: &mut egui::Ui| drop(draw(ui.ctx(), dialog, &now(None)));
        shown(&Screen::new(), &mut draw)
    };
    let texts = texts_of(&mut silent);
    assert!(!has(&texts, "welcome.test"), "nothing to test: {texts:?}");
    assert!(has(&texts, "welcome.no_input"), "{texts:?}");
    assert!(has(&texts, "welcome.playback") && has(&texts, "welcome.recording"));
    assert!(texts_of(&mut full()).contains(&"Records from Microphone".to_string()));
    let demo = full().demo.unwrap();
    for (mut dialog, pack, label, expected) in [
        (full(), PACK, "welcome.download", Pack),
        (full(), downloading, "starter_pack.cancel", Pack),
        (full(), None, "welcome.find", FindPlugins),
        (full(), None, "welcome.open_demo", OpenSong(demo)),
        (full(), None, "welcome.start_empty", StartEmpty),
        (no_input(), None, "welcome.test", Test),
        (full(), None, "welcome.test", TestInput),
        (full(), None, "welcome.audio_settings", AudioSettings),
        (silent, None, "welcome.audio_settings", AudioSettings),
        (full(), None, "welcome.show_at_start", ShowAtStart(false)),
        (full(), None, "welcome.close", Close),
    ] {
        let (screen, now, mut got) = (Screen::new(), now(pack), None);
        let mut draw = |ui: &mut egui::Ui| got = draw(ui.ctx(), &mut dialog, &now).or(got.take());
        screen.settle(&mut draw);
        screen.click_text(texts::text(label), &mut draw);
        assert_eq!(got, Some(expected), "{label}");
    }
}

#[test]
fn a_recording_test_closes_the_input_and_plays_what_it_captured_once() {
    crate::settings::with_temp_config_home(|| {
        for first_frame in [None, Some(480_000)] {
            let (mut app, driver, mic, screen) = mic_rig();
            if first_frame.is_some() {
                mic.set_output_clock("Microphone", 0);
            }
            record(&mut app, &mic, &screen, 0.25, first_frame);
            let mut draw = |ui: &mut egui::Ui| app.draw_welcome(ui.ctx());
            screen.settle(&mut draw);
            // The output has not run since the press: nothing was heard before the input closed.
            assert!(!mic.pump("Microphone", &[0.5; 480], 0, 0), "still open");
            let (mut heard, mut peak) = (0, 0.0f32);
            for _ in 0..400 {
                driver.pump_blocks(1, 480);
                let out = driver.output();
                heard += out.chunks(2).filter(|f| f[0] != 0.0 && f[1] != 0.0).count();
                peak = out.iter().fold(peak, |p, s| p.max(s.abs()));
            }
            assert!(
                (143_000..=144_500).contains(&heard),
                "{first_frame:?}: {heard}"
            );
            assert!((0.1..=0.26).contains(&peak), "{peak}");
        }
    });
}

#[test]
fn a_silent_or_lost_input_plays_nothing_and_says_so() {
    crate::settings::with_temp_config_home(|| {
        for (lost, line) in [
            (false, silence_text("Microphone")),
            (true, connect_error("Microphone", CONNECTION_LOST)),
        ] {
            let (mut app, driver, mic, screen) = mic_rig();
            if lost {
                app.apply_welcome(TestInput);
                mic.kill("Microphone");
            } else {
                record(&mut app, &mic, &screen, 0.0, None);
            }
            app.draw_welcome(&screen.ctx);
            assert_eq!(app.status.text(), Some(line.as_str()));
            driver.pump_blocks(10, 480);
            assert!(driver.output().iter().all(|&s| s == 0.0), "{line}");
        }
    });
}

#[test]
fn either_test_or_closing_the_screen_ends_a_recording() {
    crate::settings::with_temp_config_home(|| {
        for action in [Test, TestInput, Close] {
            let (mut app, driver, mic, screen) = mic_rig();
            app.apply_welcome(TestInput);
            let mut draw = |ui: &mut egui::Ui| app.draw_welcome(ui.ctx());
            let texts = shown(&screen, &mut draw);
            assert!(has(&texts, "welcome.testing_input"), "{texts:?}");
            app.apply_welcome(action.clone());
            assert!(!mic.pump("Microphone", &[0.5; 480], 0, 0), "{action:?}");
            driver.pump_blocks(10, 480);
            assert!(driver.output().iter().all(|&s| s == 0.0), "{action:?}");
        }
    });
}

#[test]
fn a_template_is_chosen_from_the_dropdown_and_escape_closes_that_first() {
    let (mut dialog, now, screen) = (full(), now(None), Screen::new());
    let mut got = Vec::new();
    let mut draw = |ui: &mut egui::Ui| got.extend(draw(ui.ctx(), &mut dialog, &now));
    screen.settle(&mut draw);
    screen.click_text(texts::text("welcome.choose"), &mut draw);
    screen.frame(vec![key(egui::Key::Escape)], &mut draw);
    screen.settle(&mut draw);
    screen.click_text(texts::text("welcome.choose"), &mut draw);
    screen.click_text("Trap", &mut draw);
    assert_eq!(got, [OpenSong(dialog.templates[0].clone())]);
}

#[test]
fn escape_closes_it_unless_an_install_question_is_open() {
    for (asking, expected) in [(false, Some(Close)), (true, None)] {
        let (mut dialog, screen) = (full(), Screen::new());
        let now = Now {
            asking,
            ..now(None)
        };
        let mut got = None;
        let mut draw = |ui: &mut egui::Ui| got = draw(ui.ctx(), &mut dialog, &now).or(got.take());
        screen.settle(&mut draw);
        screen.frame(vec![key(egui::Key::Escape)], &mut draw);
        assert_eq!(got, expected);
    }
}

#[test]
fn without_an_engine_the_practice_area_draws_and_its_value_box_takes_escape_first() {
    let mut app = SlimphonicApp::for_test();
    app.input_state.backend_override = Some(FakeInputBackend::new(&[]));
    app.open_welcome();
    let screen = Screen::sized(egui::vec2(900.0, 1400.0));
    let knob = egui::Id::new(PRACTICE_KNOB);
    turn_to(&mut app, CREATE);
    // Its texts name the control scheme's keys.
    let mut cubase = Controls::preset_with(Preset::Cubase, true);
    cubase.set_fine(Modifier::Shift);
    let (grid, copy) = (cubase.grid().label(), cubase.copy().label());
    {
        let mut draw = |ui: &mut egui::Ui| app.draw_welcome(ui.ctx());
        let texts = with_scheme(cubase, || shown(&screen, &mut draw)).join("\n");
        for sentence in [
            "Hold Shift to turn in small steps.".to_string(),
            format!("Hold {copy} and drag to create a copy. Hold {grid} to stop snapping to grid. Shift+right-click deletes notes and clips."),
        ] {
            assert!(texts.contains(&sentence), "{sentence}: {texts}");
        }
        screen
            .ctx
            .data_mut(|d| d.insert_temp(knob.with("editing"), true));
        screen.frame(vec![key(egui::Key::Escape)], &mut draw);
    }
    assert!(!knob_popup_open(&screen.ctx, knob));
    assert!(app.dialogs.welcome.is_some());
    screen.frame(vec![key(egui::Key::Escape)], &mut |ui| {
        app.draw_welcome(ui.ctx())
    });
    assert!(app.dialogs.welcome.is_none());
}

#[test]
fn escape_during_a_practice_drag_leaves_the_screen_open() {
    let (mut dialog, now) = (full(), now(None));
    dialog.topic = CREATE;
    let screen = Screen::sized(egui::vec2(900.0, 1400.0));
    // What it gave, and where the first note starts.
    let mut frame = |events| {
        let mut got = None;
        screen.frame(events, &mut |ui| got = draw(ui.ctx(), &mut dialog, &now));
        (got, dialog.practice.clip.notes[0].start_beat)
    };
    (0..3).for_each(|_| drop(frame(Vec::new())));
    let geometry = crate::ui::test_geometry::Geometry::new("performance_pane");
    let grid = geometry.get(&screen.ctx, "note_grid");
    // The first note, D4, the grid's rows running from C0 to G9.
    let y = (127.5 - 62.0) * grid.height() / 116.0;
    let from = grid.min + egui::vec2(grid.width() / 16.0, y);
    let to = from + egui::vec2(grid.width() / 4.0, 0.0);
    let moved = egui::Event::PointerMoved;
    frame(vec![moved(from), button(from, true)]);
    assert_eq!(frame(vec![moved(to)]), (None, 2.0));
    assert_eq!(frame(vec![key(egui::Key::Escape)]).0, None);
    frame(vec![button(to, false)]);
    assert_eq!(frame(vec![key(egui::Key::Escape)]).0, Some(Close));
}

#[test]
fn a_download_that_ended_short_says_so_beside_its_button() {
    for (ended, line, button) in [
        (
            Ended::Failed("no network".into()),
            "no network",
            "welcome.download",
        ),
        (
            Ended::Stopped(40_000_000),
            "Stopped at 40 of 94\u{a0}MB.",
            "welcome.go_on",
        ),
    ] {
        let (mut dialog, screen) = (full(), Screen::new());
        let now = Now {
            ended: Some(ended),
            ..now(PACK)
        };
        let mut got = None;
        let mut draw = |ui: &mut egui::Ui| got = draw(ui.ctx(), &mut dialog, &now).or(got.take());
        assert!(
            shown(&screen, &mut draw).iter().any(|t| t == line),
            "{line}"
        );
        screen.click_text(texts::text(button), &mut draw);
        assert_eq!(got, Some(Pack), "{line}");
    }
}

#[test]
fn the_packs_name_and_the_row_under_it_stay_put_until_it_is_there() {
    let long = "curl: (6) Could not resolve host: ".repeat(8);
    let idle = |ended| (PACK, ended);
    let at = [
        idle(None),
        idle(Some(Ended::Stopped(40_000_000))),
        idle(Some(Ended::Failed(long.clone()))),
        (
            Some(StarterPackView::Downloading { done: 1, size: 2 }),
            None,
        ),
        (Some(StarterPackView::Unpacking), None),
    ]
    .map(|(pack, ended)| {
        let (mut dialog, screen) = (full(), Screen::new());
        let now = Now { ended, ..now(pack) };
        let mut draw = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &mut dialog, &now));
        screen.settle(&mut draw);
        ["welcome.samples", "welcome.find"].map(|key| screen.centre_of(texts::text(key), &mut draw))
    });
    assert!(at.iter().all(|p| *p == at[0]), "{at:?}");
}

#[test]
fn every_text_has_one_size_and_the_samples_row_goes_once_the_pack_is_there() {
    for (pack, drawn, topic) in [
        (PACK, true, AROUND),
        (PACK, true, CREATE),
        (Some(StarterPackView::Listed), false, NOTES),
    ] {
        let (mut dialog, screen) = (full(), Screen::sized(egui::vec2(900.0, 1200.0)));
        dialog.topic = topic;
        let mut draw = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &mut dialog, &now(pack)));
        assert_eq!(has(&shown(&screen, &mut draw), "welcome.samples"), drawn);
        for clipped in &screen.frame(Vec::new(), &mut draw).shapes {
            crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
                let egui::Shape::Text(t) = shape else { return };
                let (text, size) = (
                    t.galley.text(),
                    t.galley.job.sections[0].format.font_id.size,
                );
                // The drawings' own: the map's names, the numbers and the notes' names.
                if size != 8.0 && text.len() > 2 && text != texts::text("welcome.title") {
                    assert_eq!(size, crate::UI_FONT_SIZE, "{text}");
                }
            });
        }
    }
}

#[test]
fn a_long_failure_reason_takes_two_lines_left_of_its_button() {
    let long = "curl: (6) Could not resolve host: ".repeat(8);
    let (mut dialog, screen) = (full(), Screen::new());
    let now = Now {
        ended: Some(Ended::Failed(long.clone())),
        ..now(PACK)
    };
    let mut draw = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &mut dialog, &now));
    screen.settle(&mut draw);
    let button = screen.centre_of(texts::text("welcome.download"), &mut draw);
    let mut line = None;
    for clipped in &screen.frame(Vec::new(), &mut draw).shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == long {
                    line = Some((t.galley.rows.len(), t.pos.x + t.galley.rect.right()));
                }
            }
        });
    }
    let (rows, right) = line.expect("the reason is painted");
    assert!(rows <= 2 && right < button.x, "{rows} rows to {right}");
}

#[test]
fn the_sound_line_names_the_servers_default_sink_where_it_is_known() {
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    driver.set_sink_description("Built-in Audio");
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    assert_eq!(
        engine.output_sound_name().as_deref(),
        Some("Built-in Audio")
    );
}

#[test]
fn without_a_pack_or_catalogue_their_buttons_are_not_drawn() {
    let (mut dialog, screen) = (full(), Screen::new());
    let now = Now {
        catalogue: false,
        ..now(None)
    };
    let mut draw = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &mut dialog, &now));
    let texts = shown(&screen, &mut draw);
    assert!(!has(&texts, "welcome.download") && !has(&texts, "welcome.find"));
}

/// The dropdown's own test is its action above; here neither button answers without files.
#[test]
fn the_demo_and_template_buttons_are_inactive_without_files() {
    let mut dialog = WelcomeDialog {
        demo: None,
        templates: Vec::new(),
        ..full()
    };
    let (screen, now, mut got) = (Screen::new(), now(None), Vec::new());
    let mut draw = |ui: &mut egui::Ui| got.extend(draw(ui.ctx(), &mut dialog, &now));
    screen.settle(&mut draw);
    screen.click_text(texts::text("welcome.open_demo"), &mut draw);
    screen.click_text(texts::text("welcome.choose"), &mut draw);
    assert!(!egui::Popup::is_any_open(&screen.ctx));
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn only_close_and_a_song_to_start_with_close_the_screen() {
    crate::settings::with_temp_config_home(|| {
        for (action, stays) in [
            (Test, true),
            (TestInput, true),
            (ShowAtStart(false), true),
            (Pack, true),
            (FindPlugins, true),
            (OpenSong("nowhere.slimphonic".into()), false),
            (StartEmpty, false),
            (AudioSettings, true),
            (Play(60), true),
            (Close, false),
        ] {
            let mut app = SlimphonicApp::for_test();
            // Never the machine's own microphone.
            app.input_state.backend_override = Some(FakeInputBackend::new(&[("Microphone", 1)]));
            app.open_welcome();
            app.apply_welcome(action.clone());
            assert_eq!(app.dialogs.welcome.is_some(), stays, "{action:?}");
            let audio = app.dialogs.audio_settings_popup_open;
            assert_eq!(audio, action == AudioSettings);
            assert_eq!(app.web_tab.manager.is_some(), action == FindPlugins);
        }
        // The box was written at once, and the next opening reads it.
        let mut app = SlimphonicApp::for_test();
        app.open_welcome();
        assert!(!app.dialogs.welcome.as_ref().unwrap().show_at_start);
        // A project that arrives some other way (a drop) closes it too.
        app.start_blank_project();
        assert!(app.dialogs.welcome.is_none());
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_finished_download_leaves_the_screen_open_for_close_to_show_the_pack() {
    crate::settings::with_temp_config_home(|| {
        use crate::starter_pack::tests::{good, Rig, SERVE};
        let mut rig = Rig::new(&good(), SERVE);
        rig.app.open_welcome();
        let screen = Screen::new();
        let mut draw = |ui: &mut egui::Ui| rig.app.draw_welcome(ui.ctx());
        screen.settle(&mut draw);
        screen.click_text(texts::text("welcome.download"), &mut draw);
        rig.finish();
        let open = rig.app.dialogs.welcome.as_ref();
        assert!(open.is_some_and(|d| d.pack_arrived));
    });
}

#[test]
fn close_shows_the_pack_only_when_it_arrived_while_the_screen_was_open() {
    use crate::ui::LeftTab;
    crate::settings::with_temp_config_home(|| {
        for (arrived, tab) in [(true, LeftTab::Samples), (false, LeftTab::Effects)] {
            let samples = test_tmp::TestDir::new("welcome_pack");
            std::fs::create_dir(samples.join(crate::starter_pack::NAME)).unwrap();
            let mut app = SlimphonicApp::for_test();
            app.starter_pack.samples = samples.join("");
            app.left_tab = LeftTab::Effects;
            app.open_welcome();
            app.dialogs.welcome.as_mut().unwrap().pack_arrived = arrived;
            app.apply_welcome(Close);
            assert!(app.dialogs.welcome.is_none());
            assert!(app.left_tab == tab, "arrived: {arrived}");
        }
    });
}

#[test]
fn the_link_opens_the_audio_settings_over_the_screen_and_escape_closes_them_first() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _driver, _mic, screen) = mic_rig();
        let mut draw = |ui: &mut egui::Ui| {
            app.draw_welcome(ui.ctx());
            let open = &app.dialogs;
            ui.data_mut(|d| {
                let state = (open.audio_settings_popup_open, open.welcome.is_some());
                d.insert_temp(egui::Id::NULL, state);
            });
        };
        let open = || {
            screen
                .ctx
                .data(|d| d.get_temp::<(bool, bool)>(egui::Id::NULL))
        };
        screen.settle(&mut draw);
        let link = screen.centre_of(texts::text("welcome.audio_settings"), &mut draw);
        // The second press raises the welcome screen's window, never over the settings.
        for _ in 0..2 {
            screen.click(link, &mut draw);
            assert_eq!(open(), Some((true, true)));
        }
        let settings = egui::Id::new(AUDIO_SETTINGS_POPUP);
        let rect = screen.ctx.memory(|m| m.area_rect(settings)).unwrap();
        let on_top = screen.ctx.layer_id_at(rect.center()).unwrap();
        assert_eq!(on_top.id, settings);
        // A click beside them closes them and nothing under it answers.
        for under in ["welcome.close", "welcome.choose"] {
            let at = screen.centre_of(texts::text(under), &mut draw);
            assert!(!rect.contains(at), "{under}");
            screen.click(at, &mut draw);
            assert_eq!(open(), Some((false, true)), "{under}");
            assert!(!egui::Popup::is_any_open(&screen.ctx), "{under}");
            screen.click(link, &mut draw);
        }
        for left in [(false, true), (false, false)] {
            screen.frame(vec![key(egui::Key::Escape)], &mut draw);
            assert_eq!(open(), Some(left));
        }
    });
}

/// How many waves the next second plays.
fn turns(driver: &FakeDriver) -> usize {
    let next = |_| {
        driver.pump_blocks(1, 480);
        driver.output().into_iter().step_by(2)
    };
    let left: Vec<f32> = (0..100).flat_map(next).collect();
    left.windows(2)
        .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
        .count()
}

fn physical(key: egui::Key, pressed: bool) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn a_letter_or_a_click_plays_its_note_once_and_a_repeat_or_a_recording_nothing() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, _mic, _) = mic_rig();
        turn_to(&mut app, NOTES);
        let screen = Screen::sized(egui::vec2(900.0, 1200.0));
        // Half a second of the tone, in D minor.
        let plays = |note| {
            let expected = (pitch_detect::note_hz(note) / 2.0).round() as usize;
            assert!(turns(&driver).abs_diff(expected) <= 1, "{note}");
        };
        let press = |app: &mut SlimphonicApp, key| {
            let down = vec![physical(key, true)];
            screen.frame(down, &mut |ui| app.draw_welcome(ui.ctx()));
        };
        press(&mut app, egui::Key::A);
        plays(50);
        press(&mut app, egui::Key::A);
        assert_eq!(turns(&driver), 0, "egui flags the second press as a repeat");
        press(&mut app, egui::Key::H);
        plays(58);
        // The last drawn key, the highest a letter plays.
        let piano = screen.ctx.read_response(egui::Id::new("welcome_piano"));
        let last = piano.unwrap().rect.right_bottom() - egui::vec2(3.0, 3.0);
        screen.click(last, &mut |ui| app.draw_welcome(ui.ctx()));
        plays(77);
        app.apply_welcome(TestInput);
        press(&mut app, egui::Key::S);
        assert_eq!(turns(&driver), 0, "recording");
    });
}

#[test]
fn a_stretch_of_the_loop_starts_the_notes_in_it_once() {
    // D at 0 and E at 4, of 8 beats.
    let started = |from, to| notes_started(&Practice::default().clip.notes, from, to);
    assert_eq!((started(3.9, 4.1), started(7.9, 8.1)), (vec![64], vec![62]));
    assert_eq!(started(1.0, 30.0), [62, 64], "longer than the loop");
    assert!(started(12.0, 12.0).is_empty() && started(0.1, 4.0).is_empty());
}

#[test]
fn space_moves_a_playhead_over_the_practice_notes_until_space_or_a_button() {
    let (mut app, driver, _mic, _) = mic_rig();
    turn_to(&mut app, CREATE);
    let screen = Screen::sized(egui::vec2(900.0, 1400.0));
    // Where the playhead is drawn after Space goes down or up.
    let space = |app: &mut SlimphonicApp, down| {
        let event = vec![physical(egui::Key::Space, down)];
        let out = screen.frame(event, &mut |ui| app.draw_welcome(ui.ctx()));
        let mut lines = out.shapes.iter().filter_map(|s| match s.shape {
            egui::Shape::LineSegment { points, stroke } => Some((points[0].x, stroke.color)),
            _ => None,
        });
        lines.rfind(|l| l.1 == palette().playhead).unwrap().0
    };
    // Past the window's fade-in, which dims every colour.
    (0..2).for_each(|_| screen.settle(&mut |ui| app.draw_welcome(ui.ctx())));
    let idle = space(&mut app, false);
    space(&mut app, true);
    assert!(space(&mut app, false) > idle);
    assert!(turns(&driver).abs_diff(147) <= 1, "D4 for half a second");
    space(&mut app, true);
    assert_eq!(space(&mut app, false), idle, "Space");
    space(&mut app, true);
    screen.click_text("Test", &mut |ui| app.draw_welcome(ui.ctx()));
    assert_eq!(space(&mut app, false), idle, "a button");
}

#[test]
fn the_test_tone_is_half_a_second_soft_and_faded_at_both_ends() {
    let tone = test_tone(48_000, 440.0);
    assert_eq!((tone.frames, tone.samples.len()), (24_000, 48_000));
    assert_eq!((tone.samples[0], tone.samples[47_999]), (0.0, 0.0));
    let peak = tone.samples.iter().fold(0.0f32, |p, s| p.max(s.abs()));
    assert!((0.19..=0.2).contains(&peak), "{peak}");
}
