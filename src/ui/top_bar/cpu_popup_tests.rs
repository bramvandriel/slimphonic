use super::{cpu_popup_rows, PluginCpuReading};
#[cfg(target_os = "linux")]
use crate::platform::memory::parse_statm_resident_pages;
use crate::theme;
use crate::ui::icons;
use crate::SlimphonicApp;
use eframe::egui;
use std::collections::HashMap;

const FRAME: f32 = 1.0 / 60.0;

fn readings(a: f32, b: f32) -> Vec<PluginCpuReading> {
    let reading = |id: &str, raw_percent| PluginCpuReading {
        id: id.to_string(),
        label: id.to_string(),
        raw_percent,
        asleep: id == "b" && raw_percent == 0.0,
    };
    vec![reading("a", a), reading("b", b)]
}

/// Each row is its plugin's mean over the last second: the first frame
/// shows the readings as they are, then each mean covers what has been
/// seen (the window growing to a second), and the rows sort by it.
#[test]
fn each_row_is_its_plugins_mean_over_the_last_second() {
    let mut averages = HashMap::new();
    let rows = cpu_popup_rows(&mut averages, readings(10.0, 0.0), FRAME);
    assert_eq!(
        rows,
        vec![("a".to_string(), 10.0, false), ("b".to_string(), 0.0, true)]
    );
    // Half a second of b at 0, then half a second at 40: a mean of 20.
    let mut rows = Vec::new();
    for _ in 1..30 {
        cpu_popup_rows(&mut averages, readings(10.0, 0.0), FRAME);
    }
    for _ in 0..30 {
        rows = cpu_popup_rows(&mut averages, readings(10.0, 40.0), FRAME);
    }
    assert_eq!(rows[0].0, "b", "sorted by the mean");
    assert!((rows[0].1 - 20.0).abs() < 0.05, "{rows:?}");
    assert!((rows[1].1 - 10.0).abs() < 1e-4, "{rows:?}");
    // Another full second at 40: the zeros have left the window.
    for _ in 0..60 {
        rows = cpu_popup_rows(&mut averages, readings(10.0, 40.0), FRAME);
    }
    assert!((rows[0].1 - 40.0).abs() < 0.05, "{rows:?}");
}

/// A plugin reads "sleeping" only while the engine would process it:
/// muted, or bypassed dry, it isn't called at all and the flag it
/// slept with is stale.
#[test]
fn a_plugin_reads_sleeping_only_while_it_would_be_processed() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let track = app.tracks[idx].track.clone();
        let gate = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = crate::clap_host::plugins_in_file(&gate)
            .expect("the bundled plugin scans")
            .remove(0);
        app.add_effect_to_chain(
            &track.effects,
            &crate::AnyPluginInfo::from_arc(std::sync::Arc::new(info)),
        );
        let slot = track.effects.snapshot()[0].clone();
        slot.readouts.set_asleep(true);
        let asleep = |app: &SlimphonicApp| app.take_plugin_cpu_peaks()[0].asleep;
        assert!(asleep(&app));
        track.set_muted(true);
        assert!(!asleep(&app), "muted");
        track.set_muted(false);
        slot.set_bypassed(true);
        assert!(slot.passes_dry(), "the Gate has no bypass of its own");
        assert!(!asleep(&app), "bypassed dry");
        slot.set_bypassed(false);
        assert!(asleep(&app));
    });
}

/// Where the frame painted the text `wanted`.
pub(super) fn text_rect(output: &egui::FullOutput, wanted: &str) -> Option<egui::Rect> {
    fn find(shape: &egui::Shape, wanted: &str) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == wanted => Some(t.visual_bounding_rect()),
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, wanted)),
            _ => None,
        }
    }
    output.shapes.iter().find_map(|c| find(&c.shape, wanted))
}

fn top_bar_frame(ctx: &egui::Context, app: &mut SlimphonicApp) -> egui::FullOutput {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| app.draw_top_bar(ui))
}

/// Every filled rectangle the frame painted, with its fill.
fn filled_rects(output: &egui::FullOutput) -> Vec<(egui::Rect, egui::Color32)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Color32)>) {
        match shape {
            egui::Shape::Rect(r) => out.push((r.rect, r.fill)),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    output.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

/// The four transport buttons, left to right: the painted rects of the transport size.
fn transport_rects(
    ctx: &egui::Context,
    output: &egui::FullOutput,
) -> Vec<(egui::Rect, egui::Color32)> {
    let height = ctx.global_style().spacing.interact_size.y;
    let mut rects: Vec<_> = filled_rects(output)
        .into_iter()
        .filter(|(r, _)| (r.width() - 28.0).abs() < 0.01 && (r.height() - height).abs() < 0.01)
        .collect();
    rects.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
    rects
}

#[test]
fn the_play_buttons_menu_lists_the_follow_modes_and_the_count_in_rows_work_with_the_metronome_off()
{
    crate::settings::with_temp_config_home(|| {
        for metronome in [false, true] {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            app.metronome_enabled = metronome;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
            let mut time = 0.0;
            let mut frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
                time += 0.05;
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_top_bar(ui))
            };
            let output = frame(&mut app, Vec::new());
            let play = transport_rects(&ctx, &output)[0].0.center();
            let button = |button, pressed| egui::Event::PointerButton {
                pos: play,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(&mut app, vec![egui::Event::PointerMoved(play)]);
            frame(&mut app, vec![button(egui::PointerButton::Secondary, true)]);
            frame(
                &mut app,
                vec![button(egui::PointerButton::Secondary, false)],
            );
            let mut open = frame(&mut app, Vec::new());
            for _ in 0..2 {
                open = frame(&mut app, Vec::new());
            }
            for label in [
                "Follow playhead: Off",
                "Follow playhead: Page jump",
                "Follow playhead: Smooth scroll",
                "Count-in",
                "On Record",
                "On Play",
                "1 bar",
                "2 bars",
            ] {
                assert!(text_rect(&open, label).is_some(), "{label} is drawn");
            }
            let mut click = |app: &mut SlimphonicApp, label: &str, open: &egui::FullOutput| {
                let pos = text_rect(open, label).unwrap().center();
                let pressed = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                frame(app, vec![egui::Event::PointerMoved(pos)]);
                frame(app, vec![pressed(true)]);
                frame(app, vec![pressed(false)]);
            };
            click(&mut app, "On Play", &open);
            assert!(app.count_in.on_play, "metronome {metronome}");
        }
    });
}

#[test]
fn the_declick_switch_writes_the_project_flag_and_saves() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        assert!(app.declick_clip_edges, "on by default");
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
        let mut time = 0.0;
        let mut frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
            time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_top_bar(ui))
        };
        let output = frame(&mut app, Vec::new());
        let play = transport_rects(&ctx, &output)[0].0.center();
        let button = |pos, button, pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let secondary = egui::PointerButton::Secondary;
        frame(&mut app, vec![egui::Event::PointerMoved(play)]);
        frame(&mut app, vec![button(play, secondary, true)]);
        frame(&mut app, vec![button(play, secondary, false)]);
        let mut open = frame(&mut app, Vec::new());
        for _ in 0..2 {
            open = frame(&mut app, Vec::new());
        }
        let pos = text_rect(&open, "Declick clip edges")
            .expect("the option is in the Play menu")
            .center();
        let primary = egui::PointerButton::Primary;
        frame(&mut app, vec![egui::Event::PointerMoved(pos)]);
        frame(&mut app, vec![button(pos, primary, true)]);
        frame(&mut app, vec![button(pos, primary, false)]);
        assert!(!app.declick_clip_edges, "the click turned it off");

        // It is saved with the project, and reopened.
        let dir =
            std::env::temp_dir().join(format!("slimphonic_declick_switch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        app.save_project_as(dir.clone()).expect("save");
        let mut reopened = SlimphonicApp::for_test();
        assert!(reopened.declick_clip_edges);
        reopened.open_project(dir.clone()).expect("open");
        assert!(!reopened.declick_clip_edges);
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn the_four_transport_buttons_keep_one_size_whatever_is_on() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        for (playing, recording, metronome) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, false, true),
            (true, true, true),
        ] {
            app.playing = playing;
            app.recording = recording;
            app.metronome_enabled = metronome;
            let output = top_bar_frame(&ctx, &mut app);
            let rects = transport_rects(&ctx, &output);
            assert_eq!(
                rects.len(),
                4,
                "{playing} {recording} {metronome}: {rects:?}"
            );
            let top = rects[0].0.top();
            assert!(
                rects.iter().all(|(r, _)| (r.top() - top).abs() < 0.01),
                "{rects:?}"
            );
        }
    });
}

#[test]
fn the_metronome_button_is_filled_with_the_accent_only_while_on() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.metronome_enabled = false;
        let output = top_bar_frame(&ctx, &mut app);
        let off = transport_rects(&ctx, &output)[3].1;
        assert_eq!(off, ctx.global_style().visuals.widgets.inactive.bg_fill);
        app.metronome_enabled = true;
        let output = top_bar_frame(&ctx, &mut app);
        assert_eq!(
            transport_rects(&ctx, &output)[3].1,
            theme::palette().daw_accent
        );
    });
}

#[test]
fn the_undo_pair_in_the_top_menu_is_the_compact_pair() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let output = top_bar_frame(&ctx, &mut app);
        let undo = text_rect(&output, icons::UNDO).expect("the Undo glyph");
        let redo = text_rect(&output, icons::REDO).expect("the Redo glyph");
        // The 44 px buttons put the glyphs 44+ px apart; the compact pair sits closer.
        let gap = redo.center().x - undo.center().x;
        assert!(gap < 44.0, "{gap}");
    });
}

#[test]
#[cfg(target_os = "linux")]
fn the_resident_pages_are_the_second_statm_field() {
    assert_eq!(
        parse_statm_resident_pages("12345 678 90 1 0 2 0"),
        Some(678)
    );
    assert_eq!(parse_statm_resident_pages("junk"), None);
    assert_eq!(parse_statm_resident_pages("1 x 3"), None);
    assert_eq!(parse_statm_resident_pages(""), None);
}

#[test]
fn the_links_button_follows_the_midi_devices_button_and_the_status_bar_has_none() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let output = top_bar_frame(&ctx, &mut app);
        let links = text_rect(&output, "Links").expect("the Links button");
        let midi = text_rect(&output, "MIDI").expect("the MIDI devices button");
        assert!(links.left() >= midi.right(), "{links:?} {midi:?}");
        assert!((links.center().y - midi.center().y).abs() < 1.0);
        assert!(
            text_rect(&output, "Link").is_none(),
            "no Link in the Status bar"
        );
    });
}

/// The means are kept only while the popup is open: closing it forgets
/// them, so the next open starts its window from nothing.
#[test]
fn closing_the_popup_forgets_the_means() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let track = app.tracks[idx].track.clone();
        let gate = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = crate::clap_host::plugins_in_file(&gate)
            .expect("the bundled plugin scans")
            .remove(0);
        app.add_effect_to_chain(
            &track.effects,
            &crate::AnyPluginInfo::from_arc(std::sync::Arc::new(info)),
        );
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
        let mut time = 0.0;
        let mut frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
            time += f64::from(FRAME);
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_top_bar(ui))
        };
        let click = |pos| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            [
                vec![egui::Event::PointerMoved(pos), button(true)],
                vec![button(false)],
            ]
        };
        let output = frame(&mut app, Vec::new());
        let cpu = text_rect(&output, "CPU").expect("the CPU button").center();
        for events in click(cpu) {
            frame(&mut app, events);
        }
        let mut open = frame(&mut app, Vec::new());
        for _ in 0..3 {
            open = frame(&mut app, Vec::new());
        }
        assert_eq!(
            app.perf.plugin_cpu_averages.len(),
            1,
            "the Gate's mean, while open"
        );
        let title = text_rect(&open, "CPU Load").expect("the title");
        let total = text_rect(&open, "0.0%").expect("the total, right-aligned");
        assert!(total.left() > title.right(), "{title:?} {total:?}");
        assert!(
            app.perf.cpu_total_average.mean().is_some(),
            "the total's mean, while open"
        );
        let memory = text_rect(&open, "Memory").expect("the Memory row");
        assert!(total.bottom() < memory.top(), "{total:?} {memory:?}");

        // A click outside closes it.
        for events in click(egui::pos2(800.0, 700.0)) {
            frame(&mut app, events);
        }
        frame(&mut app, Vec::new());
        assert!(
            app.perf.plugin_cpu_averages.is_empty(),
            "forgotten on close"
        );
        assert!(app.perf.cpu_total_average.mean().is_none(), "the total too");
    });
}
