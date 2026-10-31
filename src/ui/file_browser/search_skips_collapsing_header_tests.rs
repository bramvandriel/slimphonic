use super::*;
use crate::app_samples::sample_clip_instance_tests::write_test_wav;

/// Every text the Browser draws this frame, with where.
pub(super) fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Rect)> {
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
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| app.draw_file_browser(ctx));
    let mut texts = Vec::new();
    output
        .shapes
        .iter()
        .for_each(|c| walk(&c.shape, &mut texts));
    texts
}

pub(super) fn lists(texts: &[(String, egui::Rect)], needle: &str) -> bool {
    texts.iter().any(|(text, _)| text.contains(needle))
}

/// The search covers a library the user collapsed (its
/// `CollapsingHeader` body never runs while collapsed, so the search
/// skips the header rather than forcing it open), and once the query
/// clears the library is collapsed again, as the user left it.
#[test]
fn a_search_lists_a_collapsed_librarys_samples_and_leaves_it_collapsed() {
    let root =
        std::env::temp_dir().join(format!("slimphonic_browser_search_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    write_test_wav(&root.join("kick_drum.wav"), 44100, 441);
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.left_tab = LeftTab::Samples;
    app.sample_libraries = vec![SampleLibrary::new("Drums".into(), root.clone())];

    let texts = frame(&mut app, &ctx, Vec::new());
    assert!(lists(&texts, "kick_drum"), "open by default: {texts:?}");
    let (_, header) = texts
        .iter()
        .find(|(text, _)| text == "Drums")
        .expect("the library's header")
        .clone();
    let press = |pressed| egui::Event::PointerButton {
        pos: header.center(),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(header.center()), press(true)],
    );
    frame(&mut app, &ctx, vec![press(false)]);
    // Past the collapse animation.
    for _ in 0..30 {
        frame(&mut app, &ctx, Vec::new());
    }
    assert!(
        !lists(&frame(&mut app, &ctx, Vec::new()), "kick_drum"),
        "collapsed by the click"
    );

    app.browser_filters
        .get_mut(LeftTab::Samples)
        .push_str("kick");
    assert!(
        lists(&frame(&mut app, &ctx, Vec::new()), "kick_drum"),
        "the search lists the collapsed library's sample"
    );

    app.browser_filters.get_mut(LeftTab::Samples).clear();
    for _ in 0..30 {
        frame(&mut app, &ctx, Vec::new());
    }
    assert!(
        !lists(&frame(&mut app, &ctx, Vec::new()), "kick_drum"),
        "collapsed again once the query clears"
    );
    let _ = std::fs::remove_dir_all(&root);
}
