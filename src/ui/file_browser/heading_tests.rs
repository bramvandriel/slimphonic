use super::*;

#[test]
fn the_tab_strip_starts_one_separator_below_the_heading() {
    let ctx = crate::fonts::context();
    let mut out = None;
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::SidePanel::left("file_browser").show(ctx, |ui| {
            let (heading, strip) = browser_heading_and_tabs(ui, 0);
            out = Some((heading, strip.responses[0].rect, ui.min_rect()));
        });
    });
    let (heading, tab, used) = out.unwrap();
    assert!(
        heading.height() > 0.0 && heading.width() > 0.0,
        "no heading drawn"
    );
    // The strip starts at the Tracks pane's separator line: item spacing plus half the
    // separator below the heading.
    assert_eq!(
        tab.top() - heading.bottom(),
        3.0 + 3.0,
        "tabs start at the separator line"
    );
    assert_eq!(tab.height(), TAB_STRIP_HEIGHT);
    // Only the shared top pad sits between the pane's top and the heading.
    assert_eq!(
        heading.top() - used.top(),
        crate::ui::widgets::MAIN_PANE_HEADER_TOP_PAD
    );
}

#[test]
fn the_strip_top_is_level_with_the_tracks_separator_line() {
    let ctx = crate::fonts::context();
    let (mut line_y, mut strip_top) = (0.0, 0.0);
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        let margin = egui::Margin::same(8.0);
        egui::SidePanel::left("file_browser")
            .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(margin))
            .show(ctx, |ui| {
                strip_top = browser_heading_and_tabs(ui, 0).1.responses[0].rect.top();
            });
        egui::CentralPanel::default().show(ctx, |ui| {
            line_y = super::super::widgets::main_pane_header(ui, "Tracks");
        });
    });
    assert!(
        (line_y - strip_top).abs() <= 0.5,
        "line {line_y}, strip {strip_top}"
    );
}

#[test]
fn the_filter_box_has_equal_padding_above_and_below() {
    let ctx = crate::fonts::context();
    let (mut above, mut below) = (0.0, 0.0);
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let (_, strip) = browser_heading_and_tabs(ui, 0);
            let mut text = String::new();
            let (filter, sep) = browser_filter_box(ui, &mut text);
            above = filter.rect.top() - strip.responses[0].rect.bottom();
            below = sep.rect.center().y - filter.rect.bottom();
        });
    });
    assert!((above - below).abs() <= 0.5, "above {above}, below {below}");
}
