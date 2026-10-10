//! The app's fonts: DejaVu Sans Condensed throughout (narrow, with a far wider charset than
//! egui's Ubuntu-Light, so arrows, check marks and stars draw), egui's emoji faces behind it,
//! and DejaVu Sans Mono first for code. Bitstream Vera licence: `assets/fonts/DejaVu-LICENSE`.

use egui::{FontData, FontDefinitions, FontFamily};

/// One definition shared by the app and the glyph tests.
pub(crate) fn font_definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "DejaVuSansCondensed".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/DejaVuSansCondensed.ttf")),
    );
    fonts.font_data.insert(
        "DejaVuSansMono".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/DejaVuSansMono.ttf")),
    );
    for (family, name) in [
        (FontFamily::Proportional, "DejaVuSansCondensed"),
        (FontFamily::Monospace, "DejaVuSansMono"),
    ] {
        if let Some(list) = fonts.families.get_mut(&family) {
            // Ubuntu-Light would otherwise sit behind us unused; every glyph we have wins.
            list.retain(|n| n != "Ubuntu-Light");
            list.insert(0, name.to_owned());
        }
    }
    fonts
}

/// Every text style at the app's one font size (`UI_FONT_SIZE`), as the window sets it at start-up:
/// egui's defaults (12.5 body, 18 heading, ...) lay a panel out narrower than it really is.
pub(crate) fn apply_text_style_sizes(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    for font_id in style.text_styles.values_mut() {
        font_id.size = crate::UI_FONT_SIZE;
    }
    ctx.set_style(style);
}

/// The scale the window runs at, for the headless contexts below: a glyph's advance snaps to a
/// whole physical pixel, so text measures a few points differently at 1.0 than at 1.5.
static PROBE_PIXELS_PER_POINT: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0x3f80_0000); // 1.0

/// Called every frame by the app, before any panel measures itself.
pub(crate) fn set_probe_pixels_per_point(ppp: f32) {
    PROBE_PIXELS_PER_POINT.store(ppp.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// The scale `context()` measures at.
pub(crate) fn probe_pixels_per_point() -> f32 {
    f32::from_bits(PROBE_PIXELS_PER_POINT.load(std::sync::atomic::Ordering::Relaxed))
}

/// A `Context` with the app's fonts and text sizes already applied, at the window's scale, so a
/// headless pass measures text the way the window does. Panel probes and the width tests use it
/// instead of `Context::default()`, which would measure egui's own face at its own sizes.
pub(crate) fn context() -> egui::Context {
    context_at(probe_pixels_per_point())
}

/// `context` at an explicit scale.
pub(crate) fn context_at(pixels_per_point: f32) -> egui::Context {
    let ctx = egui::Context::default();
    ctx.set_pixels_per_point(pixels_per_point);
    apply_text_style_sizes(&ctx);
    ctx.set_fonts(font_definitions());
    // Fonts take effect at the start of the next pass.
    let _ = ctx.run(Default::default(), |_| {});
    sync_button_padding(&ctx);
    ctx
}

/// Two space characters wide in `font`: the *extra* room tabs, pills and buttons add either
/// side of a label on top of their own padding, so the tight Condensed face doesn't crowd
/// its borders.
pub(crate) fn text_breathing_room(ctx: &egui::Context, font: &egui::FontId) -> f32 {
    // Laid out, not `glyph_width`: layout snaps advances to whole pixels, so this is the width
    // two typed spaces really take.
    ctx.fonts(|f| {
        f.layout_no_wrap("  ".into(), font.clone(), egui::Color32::WHITE)
            .size()
            .x
    })
}

/// The room around a pill label in the UI font, the one value behind tabs, `pill_width_for`
/// and every egui button (through `spacing.button_padding`).
pub(crate) fn ui_breathing_room(ctx: &egui::Context) -> f32 {
    text_breathing_room(ctx, &egui::FontId::proportional(crate::UI_FONT_SIZE))
}

/// Points egui's shared button padding at `ui_breathing_room`, so every button and pill that
/// pads by `button_padding` follows the font. Cheap; run each frame because the fonts apply
/// one pass after they are set.
pub(crate) fn sync_button_padding(ctx: &egui::Context) {
    let padding = BUTTON_BASE_PAD + ui_breathing_room(ctx);
    if (ctx.style().spacing.button_padding.x - padding).abs() > 1e-3 {
        ctx.style_mut(|s| s.spacing.button_padding.x = padding);
    }
}

/// egui's own default horizontal button padding, kept under the breathing room.
pub(crate) const BUTTON_BASE_PAD: f32 = 4.0;

/// The characters among `chars` the default text font cannot draw, under `fonts`.
#[cfg(test)]
pub(crate) fn missing_glyphs(fonts: FontDefinitions, chars: &[char]) -> Vec<char> {
    let ctx = egui::Context::default();
    ctx.set_fonts(fonts);
    // Fonts are applied at the start of the next pass.
    let _ = ctx.run(Default::default(), |_| {});
    let mut missing = Vec::new();
    let _ = ctx.run(Default::default(), |ctx| {
        missing = chars
            .iter()
            .copied()
            .filter(|c| !ctx.fonts(|f| f.has_glyph(&egui::FontId::default(), *c)))
            .collect();
    });
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fallback_font_supplies_the_glyphs_egui_lacks() {
        let all = ['↓', '↑', '✓'];
        let missing = missing_glyphs(font_definitions(), &all);
        assert!(missing.is_empty(), "{missing:?} would draw as boxes");
        // Control: without our face, the undo arrow is a box.
        assert!(missing_glyphs(FontDefinitions::default(), &['↶']).contains(&'↶'));
    }

    #[test]
    fn breathing_room_is_two_measured_spaces_and_drives_the_button_padding() {
        let ctx = context();
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        let room = text_breathing_room(&ctx, &font);
        let two_spaces = ctx.fonts(|f| {
            f.layout_no_wrap("  ".into(), font.clone(), egui::Color32::WHITE)
                .size()
                .x
        });
        assert!((room - two_spaces).abs() < 0.01, "{room} vs {two_spaces}");
        assert!(room > 4.0 && room < 14.0, "implausible room {room}");
        assert_eq!(ctx.style().spacing.button_padding.x, BUTTON_BASE_PAD + room);
    }

    #[test]
    fn the_primary_face_is_dejavu_condensed() {
        let fonts = font_definitions();
        let first = |f: &FontFamily| fonts.families[f].first().cloned();
        assert_eq!(
            first(&FontFamily::Proportional).as_deref(),
            Some("DejaVuSansCondensed")
        );
        assert_eq!(
            first(&FontFamily::Monospace).as_deref(),
            Some("DejaVuSansMono")
        );
    }
}
