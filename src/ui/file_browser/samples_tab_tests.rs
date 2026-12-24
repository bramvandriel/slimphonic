use super::*;
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::InstrumentKind;

fn drawn_texts(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<(String, egui::Rect)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_string(),
                t.galley.rect.translate(t.pos.to_vec2()),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            // The Browser at its narrowest: the screen leaves it no more.
            egui::vec2(BROWSER_MIN_WIDTH, 700.0),
        )),
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_file_browser(ui));
    let mut out = Vec::new();
    output.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

fn find<'a>(texts: &'a [(String, egui::Rect)], label: &str) -> &'a egui::Rect {
    &texts
        .iter()
        .find(|(t, _)| t == label)
        .unwrap_or_else(|| panic!("{label} is drawn: {texts:?}"))
        .1
}

/// `tag` keeps each test's wav files its own: the tests run in parallel
/// and each removes its files at the end.
fn app_with_two_samples(tag: &str) -> (SlimphonicApp, Vec<PathBuf>) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Samples;
    let track = app.add_track(InstrumentKind::Sample);
    let paths: Vec<PathBuf> = ["kick", "snare"]
        .iter()
        .map(|n| temp_wav(&format!("project_section_{tag}_{n}"), 44100, 441))
        .collect();
    for (i, path) in paths.iter().enumerate() {
        app.create_sample_instance(track, path, i as f32).unwrap();
    }
    app.sample_library[0].name = "Kick".into();
    app.sample_library[1].name = "Snare".into();
    (app, paths)
}

#[test]
fn an_empty_project_shows_its_heading_and_line_above_the_filter_within_the_min_width() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Samples;
        let drawn = drawn_texts(&mut app, &ctx);
        let heading = find(&drawn, "Project");
        let empty = find(&drawn, "no project samples yet");
        let filter = find(&drawn, "Filter…");
        assert!(heading.bottom() <= empty.top() + 0.5, "heading above line");
        assert!(empty.bottom() <= filter.top(), "line above the filter box");
        let right = drawn.iter().map(|(_, r)| r.right()).fold(0.0, f32::max);
        assert!(right <= BROWSER_MIN_WIDTH, "overflow: {right}: {drawn:?}");
    });
}

/// Heights of the wide horizontal rules one frame of the Browser draws.
fn drawn_rules(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<f32> {
    let output = crate::headless_frame::run_frame(ctx, egui::RawInput::default(), |ui| {
        app.draw_file_browser(ui)
    });
    let mut ys = Vec::new();
    for clipped in &output.shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
            if let egui::Shape::LineSegment { points, .. } = shape {
                if points[0].y == points[1].y && (points[1].x - points[0].x).abs() > 100.0 {
                    ys.push(points[0].y);
                }
            }
        });
    }
    ys
}

#[test]
fn the_samples_tab_has_one_rule_above_libraries_and_none_under_the_filter_box() {
    let ctx = crate::fonts::context();
    let (mut app, paths) = app_with_two_samples("one_rule_above_libraries");
    let drawn = drawn_texts(&mut app, &ctx);
    let (libraries, filter) = (find(&drawn, "Libraries"), find(&drawn, "Filter…"));
    let rules = drawn_rules(&mut app, &ctx);
    assert!(rules.iter().any(|&y| y < libraries.top()), "{rules:?}");
    assert!(
        !rules
            .iter()
            .any(|&y| y > libraries.bottom() && y < filter.bottom() + 40.0),
        "{rules:?}"
    );
    paths.iter().for_each(|p| {
        let _ = std::fs::remove_file(p);
    });
}

#[test]
fn project_rows_are_drawn_above_the_filter_box() {
    let ctx = crate::fonts::context();
    let (mut app, paths) = app_with_two_samples("project_rows_are_drawn_above_the_filter_box");
    let drawn = drawn_texts(&mut app, &ctx);
    let filter = find(&drawn, "Filter…");
    let heading = find(&drawn, "Project");
    for name in ["Kick", "Snare"] {
        let row = find(&drawn, name);
        assert!(row.top() >= heading.bottom(), "{name} under the heading");
        assert!(row.bottom() <= filter.top(), "{name} above the filter");
    }
    assert!(!drawn.iter().any(|(t, _)| t == "no project samples yet"));
    paths.iter().for_each(|p| {
        let _ = std::fs::remove_file(p);
    });
}

#[test]
fn the_filter_reaches_the_libraries_and_not_the_project_rows() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let (mut app, paths) =
            app_with_two_samples("the_filter_reaches_the_libraries_and_not_the_project_rows");
        let root =
            std::env::temp_dir().join(format!("slimphonic_project_section_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::copy(&paths[0], root.join("tom.wav")).unwrap();
        std::fs::copy(&paths[0], root.join("hat.wav")).unwrap();
        app.sample_libraries = vec![SampleLibrary::new("Lib".into(), root.clone())];
        app.sample_dir_cache = Default::default();
        app.browser_filters
            .get_mut(LeftTab::Samples)
            .push_str("tom");
        app.browser_filters.settle_samples(&ctx, 0.0, true);
        // A few frames: the directory cache fills in the background.
        let mut drawn = Vec::new();
        for _ in 0..50 {
            drawn = drawn_texts(&mut app, &ctx);
            if drawn.iter().any(|(t, _)| t.ends_with("tom.wav")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(drawn.iter().any(|(t, _)| t == "Kick"), "{drawn:?}");
        assert!(drawn.iter().any(|(t, _)| t == "Snare"), "{drawn:?}");
        assert!(
            drawn.iter().any(|(t, _)| t.ends_with("tom.wav")),
            "{drawn:?}"
        );
        assert!(
            !drawn.iter().any(|(t, _)| t.ends_with("hat.wav")),
            "{drawn:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
        paths.iter().for_each(|p| {
            let _ = std::fs::remove_file(p);
        });
    });
}

#[test]
fn the_samples_tab_shows_no_project_path_and_a_libraries_heading_above_the_filter() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Samples;
        let dir = std::env::temp_dir().join("slimphonic_no_path_label_test");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        let drawn = drawn_texts(&mut app, &ctx);
        let path = dir.display().to_string();
        assert!(!drawn.iter().any(|(t, _)| t.contains(&path)), "{drawn:?}");
        let libraries = find(&drawn, "Libraries");
        let filter = find(&drawn, "Filter…");
        assert!(
            libraries.bottom() <= filter.top(),
            "heading above the filter"
        );
        assert!(find(&drawn, "Project").bottom() <= libraries.top());
    });
}

#[test]
fn the_broom_sits_right_of_the_project_heading_on_its_row_and_only_with_a_project_folder() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Samples;
        let broom = |ctx: &egui::Context| -> Option<egui::Rect> {
            ctx.data_mut(|d| d.get_temp(samples_tab::clean_up_pill_id()))
        };
        drawn_texts(&mut app, &ctx);
        let before = broom(&ctx);
        app.save.home = crate::app_state::ProjectHome::Saved(
            std::env::temp_dir().join("slimphonic_broom_test"),
        );
        let drawn = drawn_texts(&mut app, &ctx);
        let heading = find(&drawn, "Project");
        let rect = broom(&ctx).expect("the broom is drawn with a project folder");
        assert_ne!(Some(rect), before, "absent without a project folder");
        assert!(rect.min.x > heading.right(), "right of the heading");
        assert!(rect.min.y < heading.bottom() && rect.max.y > heading.top());
        assert!(rect.width() < 60.0, "icon only: {rect:?}");
    });
}

#[test]
fn the_samples_sort_pill_reorders_the_sample_library_in_one_undo_step() {
    let ctx = crate::fonts::context();
    let (mut app, paths) = app_with_two_samples("sort_pill");
    app.sample_library.swap(0, 1);
    let y_of = |texts: &[(String, egui::Rect)], name: &str| find(texts, name).top();
    let drawn = drawn_texts(&mut app, &ctx);
    assert!(
        y_of(&drawn, "Snare") < y_of(&drawn, "Kick"),
        "library order"
    );
    app.sort_sample_library();
    let names = |app: &SlimphonicApp| -> Vec<String> {
        app.sample_library.iter().map(|c| c.name.clone()).collect()
    };
    assert_eq!(names(&app), ["Kick", "Snare"]);
    app.undo();
    assert_eq!(names(&app), ["Snare", "Kick"]);
    let drawn = drawn_texts(&mut app, &ctx);
    assert!(find(&drawn, "Sort").right() <= BROWSER_MIN_WIDTH);
    for path in paths {
        let _ = std::fs::remove_file(path);
    }
}

/// A Samples tab whose Project holds clips named `names`, in that order.
fn app_with_clips(tag: &str, names: &[&str]) -> (SlimphonicApp, Vec<PathBuf>) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Samples;
    let track = app.add_track(InstrumentKind::Sample);
    let paths: Vec<PathBuf> = (0..names.len())
        .map(|i| temp_wav(&format!("project_group_{tag}_{i}"), 44100, 441))
        .collect();
    for (i, path) in paths.iter().enumerate() {
        app.create_sample_instance(track, path, i as f32).unwrap();
        app.sample_library[i].name = names[i].into();
    }
    (app, paths)
}

#[test]
fn clips_named_alike_up_to_a_final_letter_are_one_foldable_row_at_the_first_ones_place() {
    use super::plugin_tabs_tests::{click_text, frame, lists, y_of};
    let ctx = crate::fonts::context();
    let (mut app, paths) = app_with_clips("fold", &["A 01a", "A 01b", "B", "C 02a"]);
    let drawn = frame(&mut app, &ctx, Vec::new());
    assert!(lists(&drawn, "A 01") && lists(&drawn, "B") && lists(&drawn, "C 02a"));
    assert!(!lists(&drawn, "A 01a") && !lists(&drawn, "A 01b"), "folded");
    assert!(y_of(&drawn, "A 01") < y_of(&drawn, "B") && y_of(&drawn, "B") < y_of(&drawn, "C 02a"));
    click_text(&mut app, &ctx, "A 01");
    let drawn = frame(&mut app, &ctx, Vec::new());
    let ys = ["A 01", "A 01a", "A 01b", "B"].map(|n| y_of(&drawn, n));
    assert!(ys.windows(2).all(|w| w[0] < w[1]), "{ys:?}");
    paths.iter().for_each(|p| {
        let _ = std::fs::remove_file(p);
    });
}

#[test]
fn renaming_a_group_renames_every_clip_keeping_its_letter_in_one_undo_step() {
    use super::plugin_tabs_tests::{click_text, frame, lists, open_menu};
    let ctx = crate::fonts::context();
    let (mut app, paths) = app_with_clips("rename", &["A 01a", "A 01b", "B"]);
    open_menu(&mut app, &ctx, "A 01");
    click_text(&mut app, &ctx, "Rename");
    let key = |pressed| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut app, &ctx, vec![egui::Event::Text("Z 09".into())]);
    frame(&mut app, &ctx, vec![key(true), key(false)]);
    let names = |app: &SlimphonicApp| -> Vec<String> {
        app.sample_library.iter().map(|c| c.name.clone()).collect()
    };
    assert_eq!(names(&app), ["Z 09a", "Z 09b", "B"]);
    assert!(lists(&frame(&mut app, &ctx, Vec::new()), "Z 09"));
    app.undo();
    assert_eq!(names(&app), ["A 01a", "A 01b", "B"]);
    // A taken name renames none: a suffix would break the letter off the name.
    app.sample_library[2].name = "B 02a".into();
    assert!(app.rename_sample_group("A 01", "B 02").is_err());
    assert_eq!(names(&app), ["A 01a", "A 01b", "B 02a"]);
    paths.iter().for_each(|p| {
        let _ = std::fs::remove_file(p);
    });
}

#[test]
fn the_preview_gain_resets_to_minus_six() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.preview_decoder.gain_db = -20.0;
        app.reset_preview_gain();
        assert_eq!(app.preview_decoder.gain_db, -6.0);
        assert_eq!(crate::settings::load_preview_gain_db(), -6.0);
    });
}

#[test]
fn the_preview_gain_knob_sits_right_of_manage_libraries_in_the_bottom_row_with_its_label_between() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Samples;
        let drawn = drawn_texts(&mut app, &ctx);
        let pill = *find(&drawn, SAMPLE_LIBRARIES_BUTTON);
        let label = *find(&drawn, "Gain");
        let knob = ctx
            .read_response(egui::Id::new(samples_tab::PREVIEW_GAIN_KNOB_ID))
            .expect("the knob is drawn")
            .rect;
        assert!(pill.right() < label.left() && label.right() <= knob.left());
        for r in [label, knob] {
            assert!(
                (r.center().y - pill.center().y).abs() < 4.0,
                "one row: {r:?} {pill:?}"
            );
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn the_starter_pack_button_stands_while_no_library_is_listed_and_shows_cancel_once_pressed() {
    use crate::starter_pack::tests::Rig;
    const BUTTON: &str = "Download the starter pack";
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut rig = Rig::new(&[0; 8], "exec sleep 30");
        rig.app.left_tab = LeftTab::Samples;
        let drawn = |rig: &mut Rig, label: &str| {
            drawn_texts(&mut rig.app, &ctx).iter().any(|t| t.0 == label)
        };

        let pack = rig.app.starter_pack.pack.take();
        assert!(!drawn(&mut rig, BUTTON), "no published pack, no button");
        rig.app.starter_pack.pack = pack;
        let library = crate::ui::SampleLibrary::new("Mine".into(), "/nowhere".into());
        rig.app.sample_libraries.push(library);
        assert!(!drawn(&mut rig, BUTTON), "a library is listed");
        rig.app.sample_libraries.clear();

        let at = find(&drawn_texts(&mut rig.app, &ctx), BUTTON).center();
        crate::ui::panel_probe::hover_and_click(&ctx, at, &mut |ui| rig.app.draw_file_browser(ui));
        assert!(drawn(&mut rig, "Cancel") && drawn(&mut rig, "Downloading 0 of 0\u{a0}MB"));
    });
}
