//! The heatmap's waterfall image: rebuilt only when a row arrives, and freed with its slot.

use super::*;

const BACKGROUND: egui::Color32 = egui::Color32::from_gray(20);

fn live_textures(ctx: &egui::Context) -> usize {
    ctx.tex_manager().read().num_allocated()
}

#[test]
fn the_heatmap_image_is_rebuilt_only_when_a_row_arrives() {
    let ctx = crate::fonts::context();
    let history = HeatmapHistory::new();
    let columns = vec![-30.0_f32; DISPLAY_COLUMNS];
    HEATMAP_IMAGES.with(|n| n.set(0));
    // The first call pushes at once; then 16 ms frames until a 50 ms interval has passed.
    history.maybe_push_row(&ctx, &columns, 0.016, BACKGROUND);
    for _ in 0..3 {
        history.maybe_push_row(&ctx, &columns, 0.016, BACKGROUND);
    }
    assert_eq!(
        HEATMAP_IMAGES.with(|n| n.get()),
        1,
        "three frames inside one interval"
    );
    history.maybe_push_row(&ctx, &columns, 0.016, BACKGROUND);
    assert_eq!(HEATMAP_IMAGES.with(|n| n.get()), 2, "a row is due");
    assert_eq!(history.0.lock_ignore_poison().rows.len(), 2);
}

#[test]
fn the_newest_row_is_the_bottom_row_and_unpushed_rows_are_transparent() {
    let mut rows = VecDeque::new();
    rows.push_back(vec![-120.0_f32; DISPLAY_COLUMNS]);
    rows.push_back(vec![0.0_f32; DISPLAY_COLUMNS]);
    let image = heatmap_image(&rows, BACKGROUND);
    let pixel = |y: usize| image.pixels[y * DISPLAY_COLUMNS];
    assert_eq!(image.size, [DISPLAY_COLUMNS, HEATMAP_HISTORY_ROWS]);
    assert_eq!(pixel(0), egui::Color32::TRANSPARENT);
    assert_ne!(
        pixel(HEATMAP_HISTORY_ROWS - 1),
        pixel(HEATMAP_HISTORY_ROWS - 2)
    );
    assert_ne!(pixel(HEATMAP_HISTORY_ROWS - 2), egui::Color32::TRANSPARENT);
}

#[test]
fn a_removed_eq_slot_frees_its_heatmap() {
    let ctx = crate::fonts::context();
    let before = live_textures(&ctx);
    let history = HeatmapHistory::new();
    history.maybe_push_row(&ctx, &vec![-30.0; DISPLAY_COLUMNS], 0.1, BACKGROUND);
    let id = heatmap_history_id((7, 0));
    ctx.memory_mut(|m| m.data.insert_temp(id, history.clone()));
    ctx.memory_mut(|m| m.data.insert_temp(selected_band_id(7), 3usize));
    ctx.memory_mut(|m| {
        m.data
            .insert_temp(smoothed_spectrum_id((7, 0), true), vec![0.0f32; 4])
    });
    ctx.memory_mut(|m| {
        m.data
            .get_temp_mut_or_default::<ShownSlots>(shown_slots_id())
            .insert(7)
    });
    drop(history);
    assert_eq!(live_textures(&ctx), before + 1);

    forget_removed_slots(&ctx, || vec![7]);
    assert_eq!(
        live_textures(&ctx),
        before + 1,
        "a live slot keeps its heatmap"
    );

    forget_removed_slots(&ctx, Vec::new);
    assert_eq!(
        live_textures(&ctx),
        before,
        "the texture went with the history"
    );
    assert!(ctx
        .memory(|m| m.data.get_temp::<HeatmapHistory>(id))
        .is_none());
    assert!(ctx
        .memory(|m| m.data.get_temp::<usize>(selected_band_id(7)))
        .is_none());
    assert!(ctx
        .memory(|m| m
            .data
            .get_temp::<Vec<f32>>(smoothed_spectrum_id((7, 0), true)))
        .is_none());
}

#[test]
fn deleting_a_track_with_an_eq_frees_its_heatmap() {
    let Some(info) = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.plugin_id == crate::BUNDLED_PARAMETRIC_EQ_ID)
    else {
        eprintln!("skipping: parametric_eq.clap not found");
        return;
    };
    let ctx = crate::fonts::context();
    let before = live_textures(&ctx);
    let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let handle = app.tracks[idx].track.clone();
    app.add_effect_to_chain(
        &handle.effects,
        &crate::AnyPluginInfo::from_arc(Arc::new(info)),
    );
    let slot = handle.effects.snapshot()[0].clone();
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        draw_panel(ui, slot.id, &slot.controls, 48_000, None);
    });
    let history = HeatmapHistory::new();
    history.maybe_push_row(&ctx, &vec![-30.0; DISPLAY_COLUMNS], 0.1, BACKGROUND);
    ctx.memory_mut(|m| {
        m.data
            .insert_temp(heatmap_history_id((slot.id, 0)), history.clone())
    });
    drop(history);

    app.forget_removed_eq_memory(&ctx);
    assert_eq!(
        live_textures(&ctx),
        before + 1,
        "the track still holds the EQ"
    );

    let id = app.tracks[idx].id;
    app.delete_tracks(&[id], false);
    app.forget_removed_eq_memory(&ctx);
    assert_eq!(live_textures(&ctx), before, "the track's EQ left with it");
}
