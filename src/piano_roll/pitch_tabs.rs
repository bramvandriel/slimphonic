//! The piano roll's Piano / Scale tabs, in the second toolbar row.

use super::*;

const PITCH_TAB_LABELS: [&str; 2] = ["Piano", "Scale"];

/// The Piano / Scale tabs, `shown` open; the tab clicked, if it can be opened, and the strip
/// (whose baseline the row's rule continues). An unavailable Scale tab is dimmed and says why
/// on hover. The tabs reach down to that rule: their bottom line and the rule are one line.
pub(super) fn draw_pitch_tabs(
    ui: &mut egui::Ui,
    shown: PitchView,
    scale_available: bool,
) -> (Option<PitchView>, crate::ui::widgets::TabStrip) {
    let left = ui.available_rect_before_wrap().left();
    let width = crate::ui::widgets::tab_strip_width(ui, &PITCH_TAB_LABELS);
    let style = crate::ui::widgets::TabStyle {
        inactive: (!scale_available).then_some(1),
        foot: crate::ui::widgets::foot_to_separator(ui),
        ..crate::ui::widgets::TabStyle::plain(ui, None, egui::Rangef::new(left, left + width))
    };
    let selected = usize::from(shown == PitchView::Scale);
    let strip = crate::ui::widgets::tab_strip_styled(
        ui,
        &PITCH_TAB_LABELS,
        selected,
        ui.spacing().interact_size.y,
        style,
    );
    #[cfg(test)]
    for (label, tab) in PITCH_TAB_LABELS.iter().zip(&strip.responses) {
        performance_pane::GEOMETRY.note(ui.ctx(), format!("tab_{label}"), tab.rect);
    }
    if !scale_available {
        strip.responses[1].clone().on_hover_text(
            "No Scale tab here: this instrument names its notes (its pads), so they do not \
             follow a scale",
        );
        return (None, strip);
    }
    let clicked = strip
        .clicked
        .map(|tab| [PitchView::Piano, PitchView::Scale][tab]);
    (clicked, strip)
}
