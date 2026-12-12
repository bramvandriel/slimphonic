//! The app's fonts: DejaVu Sans Condensed throughout (narrow, with a wide charset: arrows, check
//! marks and stars draw) and DejaVu Sans Mono for code. egui's own fonts are compiled out
//! (`default_fonts` is off) and nothing sits behind DejaVu, so a glyph it lacks draws as a box.
//! Bitstream Vera licence: `assets/fonts/DejaVu-LICENSE`.

use egui::{FontData, FontDefinitions, FontFamily};

/// One definition shared by the app and the glyph tests.
pub(crate) fn font_definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::empty();
    for (family, name, bytes) in [
        (
            FontFamily::Proportional,
            "DejaVuSansCondensed",
            &include_bytes!("../assets/fonts/DejaVuSansCondensed.ttf")[..],
        ),
        (
            FontFamily::Monospace,
            "DejaVuSansMono",
            &include_bytes!("../assets/fonts/DejaVuSansMono.ttf")[..],
        ),
    ] {
        fonts.font_data.insert(
            name.to_owned(),
            std::sync::Arc::new(FontData::from_static(bytes)),
        );
        fonts.families.insert(family, vec![name.to_owned()]);
    }
    fonts
}

/// The width every hover text and callout wraps at: about 44 characters of the UI font, so an
/// explanation never grows wide compared with the window.
pub(crate) const TOOLTIP_WIDTH: f32 = 260.0;

/// Every text style at the app's one font size (`UI_FONT_SIZE`), as the window sets it at start-up:
/// egui's defaults (12.5 body, 18 heading, ...) lay a panel out narrower than it really is.
pub(crate) fn apply_text_style_sizes(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();
    style.spacing.tooltip_width = TOOLTIP_WIDTH;
    // A drag that starts on a label moves what holds it; copyable labels opt in per label.
    style.interaction.selectable_labels = false;
    for font_id in style.text_styles.values_mut() {
        font_id.size = crate::UI_FONT_SIZE;
    }
    ctx.set_global_style(style);
}

/// The one small text size across the DAW: the Triadic's "wheel" toggle, a knob's centre value,
/// axis and lane labels. A size, not a `TextStyle`, because these labels are painted with a
/// `FontId` in place and no widget looks a style up.
pub(crate) const SMALL_FONT_SIZE: f32 = 9.0;

pub(crate) fn small_font() -> egui::FontId {
    egui::FontId::proportional(SMALL_FONT_SIZE)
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
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |_| {});
    sync_button_padding(&ctx);
    ctx
}

/// Two space characters wide in `font`: the *extra* room tabs, pills and buttons add either
/// side of a label on top of their own padding, so the tight Condensed face doesn't crowd
/// its borders.
pub(crate) fn text_breathing_room(ctx: &egui::Context, font: &egui::FontId) -> f32 {
    // Laid out, not `glyph_width`: layout snaps advances to whole pixels, so this is the width
    // two typed spaces really take.
    ctx.fonts_mut(|f| {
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
    if (ctx.global_style().spacing.button_padding.x - padding).abs() > 1e-3 {
        ctx.global_style_mut(|s| s.spacing.button_padding.x = padding);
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
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |_| {});
    let mut missing = Vec::new();
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        let ctx = &ui.ctx().clone();
        missing = chars
            .iter()
            .copied()
            .filter(|c| !ctx.fonts_mut(|f| f.has_glyph(&egui::FontId::default(), *c)))
            .collect();
    });
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dejavu_draws_the_arrows_and_check_marks_and_lacks_emoji() {
        let missing = missing_glyphs(font_definitions(), &['↓', '↑', '✓', '↶']);
        assert!(missing.is_empty(), "{missing:?} would draw as boxes");
        // Control: with nothing behind DejaVu, a pictograph is a box.
        assert_eq!(missing_glyphs(font_definitions(), &['🎹']), ['🎹']);
    }

    #[test]
    fn the_app_embeds_dejavu_alone() {
        let fonts = font_definitions();
        let mut names: Vec<_> = fonts.font_data.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["DejaVuSansCondensed", "DejaVuSansMono"]);
        assert_eq!(fonts.families.len(), 2);
        assert!(fonts.families.values().all(|list| list.len() == 1));
    }

    #[test]
    fn breathing_room_is_two_measured_spaces_and_drives_the_button_padding() {
        let ctx = context();
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        let room = text_breathing_room(&ctx, &font);
        let two_spaces = ctx.fonts_mut(|f| {
            f.layout_no_wrap("  ".into(), font.clone(), egui::Color32::WHITE)
                .size()
                .x
        });
        assert!((room - two_spaces).abs() < 0.01, "{room} vs {two_spaces}");
        assert!(room > 4.0 && room < 14.0, "implausible room {room}");
        assert_eq!(
            ctx.global_style().spacing.button_padding.x,
            BUTTON_BASE_PAD + room
        );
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
