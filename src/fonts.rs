//! The app's fonts: egui's defaults (Ubuntu-Light first, so every width is unchanged) with
//! DejaVu as a fallback, so glyphs Ubuntu-Light lacks (arrows, check marks, stars) draw
//! instead of boxes. Bitstream Vera licence: `assets/fonts/DejaVu-LICENSE`.

use egui::{FontData, FontDefinitions, FontFamily};

/// One definition shared by the app and the glyph tests.
pub(crate) fn font_definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "DejaVuSans".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/DejaVuSans.ttf")),
    );
    fonts.font_data.insert(
        "DejaVuSansMono".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/DejaVuSansMono.ttf")),
    );
    // Pushed last: only glyphs every earlier face lacks fall through to these.
    for (family, name) in [
        (FontFamily::Proportional, "DejaVuSans"),
        (FontFamily::Monospace, "DejaVuSansMono"),
    ] {
        if let Some(list) = fonts.families.get_mut(&family) {
            list.push(name.to_owned());
        }
    }
    fonts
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
        // Control: without the fallback, the undo arrow is a box.
        assert!(missing_glyphs(FontDefinitions::default(), &['↶']).contains(&'↶'));
    }

    #[test]
    fn the_primary_face_is_still_first() {
        let fonts = font_definitions();
        let defaults = FontDefinitions::default();
        let (new, old) = (
            &fonts.families[&FontFamily::Proportional],
            &defaults.families[&FontFamily::Proportional],
        );
        assert_eq!(&new[..old.len()], &old[..]);
        assert_eq!(new.last().map(String::as_str), Some("DejaVuSans"));
    }
}
