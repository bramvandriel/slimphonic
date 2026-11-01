use super::*;

/// A plugin with thousands of parameters (Fire has 4634) lays out only the rows in
/// view: drawing all of them cost ~12 ms a frame in release.
#[test]
fn the_generic_list_draws_only_the_rows_in_view() {
    let controls: Vec<effects::EffectControl> = (0..3000)
        .map(|i| {
            effects::EffectControl::new(
                format!("Param {i}"),
                Arc::new(crate::atomic_value::AtomicF32::new(0.5)),
                0.0,
                1.0,
                0.5,
            )
        })
        .collect();
    let facts = PluginFacts::default();
    let ctx = crate::fonts::context();
    let mut drawn = DrawnRows::default();
    for _ in 0..2 {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    drawn = draw_generic_panel(
                        ui, &controls, None, &facts, None, true, None, false, None,
                    );
                });
            },
        );
    }
    assert!(
        !drawn.rows.is_empty() && drawn.rows[0].0 == 0,
        "the top rows are drawn"
    );
    assert!(drawn.rows.len() < 60, "{} rows laid out", drawn.rows.len());
}
