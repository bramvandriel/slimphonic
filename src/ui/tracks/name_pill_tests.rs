use super::*;

fn fill_of(ctx: &egui::Context, r: &egui::Response) -> Option<egui::Color32> {
    ctx.data(|d| d.get_temp(r.id.with("toggle_fill")))
}

/// The name pill is a `PillStyle::TRACK` pill: bare while unselected, the track's
/// colour while selected; the add-track pill is as tall, in the DAW colours.
#[test]
fn the_name_pill_and_the_add_pill_share_one_height() {
    let ctx = crate::fonts::context();
    let highlight = egui::Color32::from_rgb(200, 90, 40);
    let mut rects = Vec::new();
    let mut fills = Vec::new();
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        let ctx = &ui.ctx().clone();
        egui::CentralPanel::default().show_inside(ui, |ui| {
            for selected in [false, true] {
                let r = draw_track_name_button(ui, selected, highlight, "Bass", None, None);
                fills.push(fill_of(ctx, &r));
                rects.push(r.rect);
            }
            let add_width = super::super::widgets::pill_width(ui, ADD_TRACK_LABEL);
            let add = super::super::widgets::pill_sized(
                ui,
                ADD_TRACK_LABEL,
                egui::vec2(add_width, KNOB_SIZE),
                false,
                crate::theme::palette().daw_accent,
                true,
            );
            fills.push(fill_of(ctx, &add));
            rects.push(add.rect);
        });
    });
    for r in &rects[..2] {
        assert_eq!(r.size(), egui::vec2(NAME_COL_WIDTH, KNOB_SIZE));
    }
    assert_eq!(rects[2].height(), KNOB_SIZE);
    assert!(rects[2].width() < NAME_COL_WIDTH, "{:?}", rects[2]);
    assert_eq!(fills[0], Some(egui::Color32::TRANSPARENT));
    assert_eq!(fills[1], Some(highlight));
    let daw_base = ctx.global_style().visuals.widgets.inactive.bg_fill;
    assert_eq!(fills[2], Some(daw_base));
}
