use eframe::egui;

/// The actual bug behind "middle-drag pan only moves horizontally":
/// `ScrollArea::id_salt(salt)` stores `Id::new(salt)`, then computes
/// its own persisted state's id as `ui.make_persistent_id(that_Id)`
/// -- a *double* hash of the original salt string. Code that instead
/// calls `ui.make_persistent_id(salt)` directly (a single hash, what
/// an earlier version of the vertical-nudge code did) lands on a
/// completely different id that the real `ScrollArea` never reads or
/// writes -- a silent no-op, not a missing feature.
///
/// Proven against egui's own live behavior, not a guess at its
/// internals: an offset stored at the *fixed* (double-hashed) id
/// must be the exact offset a real `ScrollArea` with that same
/// `id_salt` reports back on its next render.
#[test]
fn double_hashed_id_matches_a_real_scroll_areas_own_persisted_state() {
    let ctx = egui::Context::default();

    // Sanity check: the two candidate computations must actually
    // differ, or this test would prove nothing either way.
    let mut buggy_single_hash_id = None;
    let mut fixed_double_hash_id = None;
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            buggy_single_hash_id = Some(ui.make_persistent_id("piano_roll_scroll"));
            fixed_double_hash_id = Some(ui.make_persistent_id(egui::Id::new("piano_roll_scroll")));
        });
    });
    assert_ne!(buggy_single_hash_id, fixed_double_hash_id);

    // Prime it: a real ScrollArea must render at least once before
    // anything exists under its id to load -- exactly the ordering
    // the real piano roll already guarantees (its ScrollArea has
    // rendered many times by the time a user middle-drags it), but
    // the injection frame below needs it spelled out, or `State::
    // load` returns `None` and silently skips the injection.
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("piano_roll_scroll")
                .max_height(50.0)
                .show(ui, |ui| {
                    ui.allocate_space(egui::vec2(10.0, 500.0));
                });
        });
    });

    // Inject a known offset at the fixed id (exactly what the
    // vertical-nudge code does), on its own frame.
    let injected = 123.0_f32;
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let id = ui.make_persistent_id(egui::Id::new("piano_roll_scroll"));
            if let Some(mut state) = egui::scroll_area::State::load(ui.ctx(), id) {
                state.offset.y = injected;
                state.store(ui.ctx(), id);
            }
        });
    });

    // A real ScrollArea with the same `id_salt`, rendered fresh,
    // must report exactly that offset back.
    let mut observed_offset = None;
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let output = egui::ScrollArea::vertical()
                .id_salt("piano_roll_scroll")
                .max_height(50.0)
                .show(ui, |ui| {
                    ui.allocate_space(egui::vec2(10.0, 500.0));
                });
            observed_offset = Some(output.state.offset.y);
        });
    });
    assert_eq!(
        observed_offset,
        Some(injected),
        "an offset stored at the fixed (double-hashed) id must be the one the real ScrollArea actually reads"
    );
}
