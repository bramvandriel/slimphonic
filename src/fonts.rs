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

/// A `Context` with the app's fonts already applied, so a headless pass measures text the way the
/// window does. Panel probes and the width tests use it instead of `Context::default()`, which
/// would measure egui's own face.
pub(crate) fn context() -> egui::Context {
    let ctx = egui::Context::default();
    ctx.set_fonts(font_definitions());
    // Fonts take effect at the start of the next pass.
    let _ = ctx.run(Default::default(), |_| {});
    ctx
}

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
        let all = ['↶', '↷', '↓', '↑', '✓', '⬇', '⬆', '✔', '★', '⚠'];
        let missing = missing_glyphs(font_definitions(), &all);
        assert!(missing.is_empty(), "{missing:?} would draw as boxes");
        // Control: without our face, the undo arrow is a box.
        assert!(missing_glyphs(FontDefinitions::default(), &['↶']).contains(&'↶'));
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
