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
            egui::vec2(1200.0, 700.0),
        )),
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| app.draw_file_browser(ctx));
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
fn the_clips_tab_no_longer_has_a_samples_group() {
    let ctx = crate::fonts::context();
    let (mut app, paths) = app_with_two_samples("the_clips_tab_no_longer_has_a_samples_group");
    app.left_tab = LeftTab::Clips;
    let drawn = drawn_texts(&mut app, &ctx);
    // Below the tab strip: the tab itself is also labelled "Samples".
    let strip_bottom = find(&drawn, "Clips").bottom();
    for gone in ["Samples", "Kick", "Snare", "No samples placed yet."] {
        let in_body = drawn
            .iter()
            .any(|(t, r)| t == gone && r.top() > strip_bottom);
        assert!(!in_body, "{gone}: {drawn:?}");
    }
    find(&drawn, "MIDI");
    find(&drawn, "Automation");
    paths.iter().for_each(|p| {
        let _ = std::fs::remove_file(p);
    });
}
