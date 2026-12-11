//! Panes (`styled_pane`, `titled_pane`, pane headings), pill buttons and
//! rows, label-knob rows and the neutral checkbox: the look every
//! dedicated plugin panel shares.

use super::*;

// Pane + pill button: the look shared by every dedicated plugin panel.

/// The top and bottom margin: the rounded fill and the wrapped accent corner are drawn tight
/// enough that content needs little vertical room.
pub(crate) const PANE_MARGIN: f32 = 6.0;
/// The left margin: the accent strip plus 10 points of clear room.
pub(crate) const PANE_LEFT_MARGIN: f32 = PANE_ACCENT_EDGE_WIDTH + 10.0;
/// The right margin: 10 points, so a knob or pill never sits on the rounded edge.
pub(crate) const PANE_RIGHT_MARGIN: f32 = 10.0;
/// The width of the accent strip visible down a pane's own left edge.
pub(crate) const PANE_ACCENT_EDGE_WIDTH: f32 = 4.0;
/// The corner radius of the pane fill's right corners.
const PANE_ROUNDING: f32 = 3.0;
/// The fill's left corners curve away more than the plate's, so the accent wraps the corner.
const PANE_FILL_LEFT_ROUNDING: f32 = 5.0;
/// The plate's right edge lies this far inside the fill's flat interior, past the end of the
/// fill's left curve.
const PANE_PLATE_OVERLAP: f32 = 2.0;
/// The plate's left corner radius, smaller than the fill's so the accent shows in the curve.
const PANE_PLATE_ROUNDING: f32 = 3.0;
/// Set once on every pane's content `Ui` (see [`styled_pane`]).
pub(crate) const KNOB_SPACING: f32 = 4.0;
/// Every pill button is this wide so a row lines up as equal segments.
pub(crate) const PILL_WIDTH: f32 = 26.0;
/// Same height as `KnobSize::M`, so a pill row and a mid-sized knob row
/// placed side by side line up without extra per-caller
/// vertical-centering math.
pub(crate) const PILL_HEIGHT: f32 = KnobSize::M.px();
pub(crate) const PILL_SPACING: f32 = 2.0;
/// The gap between a plugin panel's panes, in a row and from row to row (Bram, 2026-12-06).
/// The Luthier keeps a 4.0 of its own.
pub(crate) const PANEL_ROW_GAP: f32 = 6.0;
/// The gap between parts of one block (a waveform and its scrollbar, a curve and its readout).
pub(crate) const BLOCK_GAP: f32 = 3.0;
/// The gap between a panel's top row (Init, Browse, the preset bar) and the panes under it:
/// the panel's outer margin.
pub(crate) const TOP_ROW_GAP: f32 = 8.0;

/// Call right after a panel's top row: the space that makes the gap to the next row exactly
/// [`TOP_ROW_GAP`], counting the item spacing that follows every widget.
pub(crate) fn top_row_gap(ui: &mut egui::Ui) {
    ui.add_space(TOP_ROW_GAP - ui.spacing().item_spacing.y);
}

/// The scroll area a dedicated plugin panel sits in: its window is sized to the panel, so the
/// area only matters when the screen is smaller, and its scroll bars never show (Bram,
/// 2026-11-10: egui's floating bars appeared on hover over a sub-pixel overflow). The wheel and
/// a drag still scroll.
pub(crate) fn panel_scroll_area() -> egui::ScrollArea {
    egui::ScrollArea::both()
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
}

/// The shared box for a dedicated plugin panel: the pane's flat fill (`widgets.noninteractive`)
/// over an accent plate of the pane's own size. The fill starts `PANE_ACCENT_EDGE_WIDTH` in
/// from the plate and rounds its left corners more than the plate does, so the accent wraps the corner and runs a little way along
/// the top and bottom edges. In the rich look the strip glows. `min_height` height-matches boxes
/// in a row (`0.0` sizes to content); `fixed_width` forces a width. The accent is
/// `ui.visuals().selection.bg_fill`.
pub(crate) fn styled_pane<R>(
    ui: &mut egui::Ui,
    min_height: f32,
    fixed_width: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Rect, R) {
    styled_pane_in_state(
        ui,
        super::WidgetState::Active,
        min_height,
        fixed_width,
        add_contents,
    )
}

/// [`styled_pane`] whose left edge is the accent, or, inactive (`state`,
/// or drawn inside an inactive scope), [`super::InactiveLook::edge`].
fn styled_pane_in_state<R>(
    ui: &mut egui::Ui,
    state: super::WidgetState,
    min_height: f32,
    fixed_width: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Rect, R) {
    let inactive = state == super::WidgetState::Inactive
        || super::WidgetState::current() == super::WidgetState::Inactive;
    let edge = if inactive {
        super::inactive_look(ui.visuals()).edge
    } else {
        ui.visuals().selection.bg_fill
    };
    let margin = egui::Margin {
        left: PANE_LEFT_MARGIN as i8,
        right: PANE_RIGHT_MARGIN as i8,
        top: PANE_MARGIN as i8,
        bottom: PANE_MARGIN as i8,
    };
    // Placeholders reserved before `add_contents` runs, so all end up behind the real widgets
    // it draws, in this paint order: plate, glow, fill, grain.
    let plate_idx = ui.painter().add(egui::Shape::Noop);
    let glow_idx = ui.painter().add(egui::Shape::Noop);
    let fill_idx = ui.painter().add(egui::Shape::Noop);
    let grain_idx = ui.painter().add(egui::Shape::Noop);

    let outer_bounds = ui.available_rect_before_wrap();
    let mut inner_rect = outer_bounds - margin;
    if let Some(w) = fixed_width {
        inner_rect.set_width(w - margin.sum().x);
    }
    inner_rect.set_height((min_height - margin.sum().y).max(0.0));
    let mut content_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
    content_ui.set_min_height(inner_rect.height());
    if let Some(w) = fixed_width {
        content_ui.set_min_width(w - margin.sum().x);
    }
    content_ui.spacing_mut().item_spacing = egui::vec2(KNOB_SPACING, KNOB_SPACING);
    let ret = add_contents(&mut content_ui);
    #[cfg(test)]
    assert_content_clears_the_side_margins(&content_ui, inner_rect, fixed_width);
    let mut final_rect = content_ui.min_rect() + margin;
    final_rect.max.y = final_rect.max.y.max(outer_bounds.min.y + min_height);
    if let Some(w) = fixed_width {
        final_rect.max.x = final_rect.min.x + w;
    }

    let plate = final_rect;
    // The plate is the pane's own rect, clipped to the band the accent shows in: its right edge
    // is cut under the fill's interior, so no plate edge is flush with the fill's right edge.
    ui.painter()
        .with_clip_rect(pane_plate_band(final_rect))
        .set(
            plate_idx,
            egui::Shape::rect_filled(
                plate,
                egui::CornerRadius {
                    nw: PANE_PLATE_ROUNDING as u8,
                    sw: PANE_PLATE_ROUNDING as u8,
                    ne: PANE_ROUNDING as u8,
                    se: PANE_ROUNDING as u8,
                },
                edge,
            ),
        );
    if !inactive {
        let strip = egui::Rect::from_min_size(
            plate.min,
            egui::vec2(PANE_ACCENT_EDGE_WIDTH, plate.height()),
        );
        if let Some(glow) = super::look::strip_glow(ui.painter(), strip, edge) {
            ui.painter().set(glow_idx, glow);
        }
    }
    let fill_rounding = egui::CornerRadius {
        nw: PANE_FILL_LEFT_ROUNDING as u8,
        sw: PANE_FILL_LEFT_ROUNDING as u8,
        ne: PANE_ROUNDING as u8,
        se: PANE_ROUNDING as u8,
    };
    let fill = pane_fill_rect(final_rect);
    ui.painter().set(
        fill_idx,
        egui::Shape::rect_filled(
            fill,
            fill_rounding,
            ui.visuals().widgets.noninteractive.bg_fill,
        ),
    );
    // The grain is the panel's material, so an inactive pane keeps it.
    if let Some(grain) = super::look::pane_texture(ui.painter(), fill, fill_rounding) {
        ui.painter().set(grain_idx, grain);
    }
    ui.allocate_rect(final_rect, egui::Sense::hover());

    (final_rect, ret)
}

/// Test support, run by every pane every test draws: a fixed-width pane's content stays inside
/// the width its margins leave (a content-sized pane grows around its content, so it cannot
/// overflow into them).
#[cfg(test)]
fn assert_content_clears_the_side_margins(
    content: &egui::Ui,
    inner: egui::Rect,
    fixed_width: Option<f32>,
) {
    let used = content.min_rect();
    assert!(
        fixed_width.is_none()
            || (used.min.x >= inner.min.x - 0.5 && used.max.x <= inner.max.x + 0.5),
        "pane content {used:?} reaches into the side margins of {inner:?}"
    );
}

/// The part of the accent plate that is painted: the left band the accent shows in, ending
/// under the fill's flat interior.
fn pane_plate_band(pane: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_size(
        pane.min,
        egui::vec2(
            PANE_ACCENT_EDGE_WIDTH + PANE_FILL_LEFT_ROUNDING + PANE_PLATE_OVERLAP,
            pane.height(),
        ),
    )
}

/// The pane fill: the pane without its accent strip. Never overhangs the plate.
fn pane_fill_rect(pane: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(pane.min.x + PANE_ACCENT_EDGE_WIDTH, pane.min.y),
        pane.max,
    )
}

/// `widths` with the last widened so a row of panes separated by `gap`
/// ends exactly at `row_width`; never narrows (a row already wider comes
/// back unchanged).
pub(crate) fn stretch_last(widths: &[f32], row_width: f32, gap: f32) -> Vec<f32> {
    let mut out = widths.to_vec();
    if let Some(last) = out.last_mut() {
        let used = widths.iter().sum::<f32>() + gap * (widths.len() - 1) as f32;
        *last += (row_width - used).max(0.0);
    }
    out
}

#[cfg(test)]
mod side_margin_tests {
    use super::*;

    fn pane_with_content_of(pane_width: f32, content_width: f32) {
        let ctx = crate::fonts::context();
        crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            styled_pane(ui, 0.0, Some(pane_width), |ui| {
                ui.allocate_exact_size(egui::vec2(content_width, 10.0), egui::Sense::hover());
            });
        });
    }

    #[test]
    fn no_pane_content_reaches_into_the_side_margins() {
        let width = 100.0;
        pane_with_content_of(width, width - pane_horizontal_margins());
    }

    #[test]
    #[should_panic(expected = "reaches into the side margins")]
    fn content_one_point_too_wide_is_caught() {
        let width = 100.0;
        pane_with_content_of(width, width - pane_horizontal_margins() + 1.0);
    }
}

#[cfg(test)]
mod stretch_last_tests {
    use super::*;

    #[test]
    fn the_last_pane_widens_so_the_row_ends_exactly_at_the_row_width() {
        let out = stretch_last(&[100.0, 80.0, 60.0], 400.0, 4.0);
        assert_eq!(&out[..2], &[100.0, 80.0]);
        assert_eq!(out.iter().sum::<f32>() + 8.0, 400.0);
    }

    #[test]
    fn a_row_already_wider_is_returned_unchanged() {
        let widths = [100.0, 200.0];
        assert_eq!(stretch_last(&widths, 250.0, 4.0), widths);
    }

    #[test]
    fn the_gap_counts_between_panes_only() {
        assert_eq!(stretch_last(&[50.0], 120.0, 10.0), vec![120.0]);
        assert_eq!(stretch_last(&[50.0, 50.0], 120.0, 10.0), vec![50.0, 60.0]);
        assert!(stretch_last(&[], 120.0, 10.0).is_empty());
    }
}

#[cfg(test)]
mod pane_fill_rect_tests {
    use super::*;

    fn pane() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(100.0, 50.0))
    }

    #[test]
    fn the_plates_right_edge_lies_inside_the_fill_and_the_fill_never_overhangs_it() {
        let (plate, fill) = (pane_plate_band(pane()), pane_fill_rect(pane()));
        assert!(fill.min.y >= plate.min.y, "top");
        assert!(fill.max.y <= plate.max.y, "bottom");
        assert_eq!(
            fill.min.x,
            plate.min.x + PANE_ACCENT_EDGE_WIDTH,
            "left: the strip is exactly the edge width"
        );
        assert!(
            plate.max.x >= fill.min.x + PANE_FILL_LEFT_ROUNDING + PANE_PLATE_OVERLAP
                && plate.max.x < fill.max.x,
            "the plate ends under the fill's flat interior"
        );
    }

    #[test]
    fn the_accent_shows_around_the_top_left_corner() {
        const { assert!(PANE_FILL_LEFT_ROUNDING > PANE_PLATE_ROUNDING) };
        let (plate, fill) = (pane_plate_band(pane()), pane_fill_rect(pane()));
        assert_eq!(
            fill.min.y, plate.min.y,
            "the curve, not a gap, shows the accent"
        );
    }
}

/// The gap between a pane heading's accent rule and the pane's content.
const PANE_HEADING_GAP: f32 = 5.0;
/// How far below the heading text its accent rule sits.
const PANE_HEADING_RULE_OFFSET: f32 = 2.0;

/// A pane heading's text: uppercase, strong, letter-spaced, at the same
/// size as every other label (`crate::UI_FONT_SIZE`), so it differs from
/// body text by weight only.
fn pane_heading_text(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text.into().to_uppercase())
        .strong()
        .size(crate::UI_FONT_SIZE)
        .extra_letter_spacing(1.1)
}

/// The single-line width a pane heading's text takes in `ui`'s style, so
/// a fixed-width pane can be made at least that wide.
pub(crate) fn pane_heading_width(ui: &egui::Ui, text: &str) -> f32 {
    let widget_text: egui::WidgetText = pane_heading_text(text).into();
    widget_text
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
        .size()
        .x
}

/// A pane heading whose accent rule isn't painted yet: its width is the
/// pane's, known only once the pane's content has been laid out. Made by
/// [`pane_heading`], finished by [`PaneHeading::finish`]; [`titled_pane`]
/// does both.
pub(crate) struct PaneHeading {
    rule: egui::layers::ShapeIdx,
    left: f32,
    y: f32,
    /// The title text's rect, for centring a switch beside it.
    text: egui::Rect,
    state: super::WidgetState,
}

/// Draws a pane heading — uppercase, letter-spaced, with a thin rule in
/// the accent every knob ring and `styled_pane`'s left edge use, so the
/// heading reads as belonging to its pane — and reserves the rule, to be
/// finished once the width it spans is known. Never read that width off
/// `available_width()`: in a content-sized pane that is the window's,
/// and the rule runs across the whole window. [`titled_pane`] heads a
/// whole pane; a section inside one finishes its heading itself.
///
/// The title is the palette's lightest grey; only the rule carries the accent.
///
/// Inside an inactive [`super::widget_state_scope`] the title takes the
/// inactive text grey and the rule the inactive underline grey
/// ([`super::inactive_look`]); the strong text style ignores the scope's
/// text override, so the heading copies it.
pub(crate) fn pane_heading(ui: &mut egui::Ui, text: impl Into<String>) -> PaneHeading {
    pane_heading_with_room(ui, text, 0.0, 0.0, false)
}

/// [`pane_heading`] whose row is `room` wider than the title, kept free for
/// a switch placed afterwards, so a content-sized pane is wide enough for it, and whose title
/// starts `lead` right of the row's left edge (the fold triangle's place).
fn pane_heading_with_room(
    ui: &mut egui::Ui,
    text: impl Into<String>,
    room: f32,
    lead: f32,
    lit: bool,
) -> PaneHeading {
    let state = super::WidgetState::current();
    let mut text = pane_heading_text(text);
    text = text.color(match state {
        // The scope has put the inactive text colour there already.
        super::WidgetState::Inactive => ui.visuals().text_color(),
        super::WidgetState::Active if lit => crate::theme::palette().daw_accent,
        super::WidgetState::Active => crate::theme::palette().selection_stroke,
    });
    let origin = ui.cursor().left();
    let resp = if lead > 0.0 {
        ui.horizontal(|ui| {
            ui.add_space(lead);
            ui.label(text)
        })
        .inner
    } else {
        ui.label(text)
    };
    if room > 0.0 || lead > 0.0 {
        ui.set_min_width(resp.rect.width() + room + lead);
    }
    let rule = ui.painter().add(egui::Shape::Noop);
    ui.add_space(PANE_HEADING_GAP);
    PaneHeading {
        rule,
        left: if lead > 0.0 { origin } else { resp.rect.left() },
        y: resp.rect.bottom() + PANE_HEADING_RULE_OFFSET,
        text: resp.rect,
        state,
    }
}

impl PaneHeading {
    /// Paints the rule from the heading's left edge to `right`.
    pub(crate) fn finish(self, ui: &egui::Ui, right: f32) {
        let color = match self.state {
            super::WidgetState::Active => ui.visuals().selection.bg_fill,
            super::WidgetState::Inactive => super::inactive_look(ui.visuals()).underline,
        };
        ui.painter().set(
            self.rule,
            egui::Shape::hline(
                self.left..=right.max(self.left),
                self.y,
                egui::Stroke::new(1.0_f32, color),
            ),
        );
    }

    /// Paints the rule to the inner right edge of `pane`, the rect of the
    /// [`styled_pane`] this heading sits in.
    pub(crate) fn finish_in_pane(self, ui: &egui::Ui, pane: egui::Rect) {
        self.finish(ui, pane.max.x - PANE_RIGHT_MARGIN);
    }
}

/// Half the fold triangle's size; it points right folded, down open.
pub(crate) const FOLD_TRIANGLE_HALF: f32 = 4.0;
const FOLD_GLYPH: egui::Color32 = egui::Color32::from_gray(165);
const FOLD_GLYPH_HOVER: egui::Color32 = egui::Color32::from_gray(225);

/// Paints a disclosure triangle around `centre` (a Tracks header's, a foldable pane's).
pub(crate) fn paint_fold_triangle(ui: &egui::Ui, centre: egui::Pos2, folded: bool, hovered: bool) {
    let h = FOLD_TRIANGLE_HALF;
    let points = if folded {
        vec![
            centre + egui::vec2(-h * 0.7, -h),
            centre + egui::vec2(h * 0.9, 0.0),
            centre + egui::vec2(-h * 0.7, h),
        ]
    } else {
        vec![
            centre + egui::vec2(-h, -h * 0.7),
            centre + egui::vec2(h, -h * 0.7),
            centre + egui::vec2(0.0, h * 0.9),
        ]
    };
    let colour = if hovered {
        FOLD_GLYPH_HOVER
    } else {
        FOLD_GLYPH
    };
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        colour,
        egui::Stroke::NONE,
    ));
}

/// A [`styled_pane`] headed by `title`, whose accent rule spans exactly
/// the pane's inner width: from the content's left edge to the right
/// margin. The content closure runs top-down under the heading (never
/// inheriting a parent row's horizontal layout, section 6 of
/// `StyleGuideAndTips.md`), and in it `ui.min_rect().width()` is the
/// pane's content width so far: a button spanning the pane takes that.
/// The standard pane for every plugin panel.
pub(crate) fn titled_pane<R>(
    ui: &mut egui::Ui,
    title: &str,
    min_height: f32,
    fixed_width: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Rect, R) {
    titled_pane_in_state(
        ui,
        title,
        super::WidgetState::Active,
        min_height,
        fixed_width,
        add_contents,
    )
}

/// [`titled_pane`] in `state`: inactive, its heading, rule and content
/// look like a bypassed effect slot and take no input
/// ([`super::widget_state_scope`]), and its left edge is
/// [`super::InactiveLook::edge`] instead of the accent.
pub(crate) fn titled_pane_in_state<R>(
    ui: &mut egui::Ui,
    title: &str,
    state: super::WidgetState,
    min_height: f32,
    fixed_width: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Rect, R) {
    let options = PaneOptions {
        min_height,
        fixed_width,
        state,
        ..Default::default()
    };
    let (rect, _, ret) = titled_pane_with(ui, title, options, add_contents);
    (rect, ret.expect("a pane that never folds is always open"))
}

/// Gap between a heading's title and its power switch.
const PANE_SWITCH_GAP: f32 = 8.0;

/// A [`titled_pane`] whose heading ends in a [`power_toggle`] showing `on`,
/// right-aligned to the pane's inner right edge. The heading and the switch
/// stay live; the content is inactive while `on` is false. The click is the
/// caller's to apply (the returned response). Content-sized, the heading row
/// is title + gap + switch wide.
pub(crate) fn titled_pane_with_switch<R>(
    ui: &mut egui::Ui,
    title: &str,
    on: bool,
    min_height: f32,
    fixed_width: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Rect, egui::Response, R) {
    let options = PaneOptions {
        min_height,
        fixed_width,
        switch: Some(on),
        ..Default::default()
    };
    let (rect, switch, ret) = titled_pane_with(ui, title, options, add_contents);
    (
        rect,
        switch.expect("a switch was asked for"),
        ret.expect("a pane that never folds is always open"),
    )
}

/// What [`titled_pane_with`] can vary; the default is a plain [`titled_pane`].
#[derive(Clone, Copy, Default)]
pub(crate) struct PaneOptions {
    pub min_height: f32,
    pub fixed_width: Option<f32>,
    pub state: super::WidgetState,
    /// `Some(on)`: a power switch ends the heading ([`titled_pane_with_switch`]).
    pub switch: Option<bool>,
    /// Whether the pane folds to its heading (it starts open).
    pub foldable: bool,
    /// The heading while folded, when it should name more than the pane (a row of panes folds
    /// by its first pane's heading).
    pub folded_title: Option<&'static str>,
    /// Keys the fold state instead of the title, so panes of one row share it and fold
    /// together by either heading.
    pub fold_key: Option<&'static str>,
    /// The heading in the DAW accent: something in the pane is switched on (Output's Listen).
    pub lit: bool,
    /// Inactive only looks inactive: the content still takes input (no cover).
    pub takes_input_when_inactive: bool,
}

/// Whether the foldable pane keyed `key` (its title, or [`PaneOptions::fold_key`]) is open, as
/// [`titled_pane_with`] reads it; a row that sizes its panes by the fold asks it first.
pub(crate) fn pane_is_open(ui: &egui::Ui, key: &str) -> bool {
    // The id first: no `ui.*` inside a memory closure.
    let id = ui.make_persistent_id(("pane_fold", key));
    ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(true)
}

/// A foldable pane's heading: the triangle's lead room at the left.
const PANE_FOLD_LEAD: f32 = 14.0;

/// The one titled pane every wrapper goes through. A foldable pane
/// ([`PaneOptions::foldable`]) has a disclosure triangle at the left of its heading, and a click
/// anywhere on the heading row folds it to the heading alone. Its fold state lives in egui
/// memory under the caller's id scope (`ui.id()`, so push the plugin's id first), per title
/// (or [`PaneOptions::fold_key`]), for the run of the app. A panel draws a foldable pane under a fixed `ui.push_id("<name>", ..)`
/// with its plugin instance: an automatic id shifts when the layout above changes. Returns the pane's rect, the switch's response and the contents'
/// result, `None` while folded (the closure does not run: a caller skips the other panes of
/// a folded row on `ret.is_none()`). Fold stacked panes, or whole rows, never one pane
/// beside panes that stay open.
pub(crate) fn titled_pane_with<R>(
    ui: &mut egui::Ui,
    title: &str,
    options: PaneOptions,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Rect, Option<egui::Response>, Option<R>) {
    titled_pane_headed(
        ui,
        title,
        options,
        |ui, heading, pane| {
            options.switch.map(|on| {
                let side = pane_switch_side(ui);
                let center = egui::pos2(
                    pane.max.x - PANE_RIGHT_MARGIN - side / 2.0,
                    heading.center().y,
                );
                let at = egui::Rect::from_center_size(center, egui::vec2(side, side));
                // A child, not `ui.put`: put advances the parent's cursor to the
                // switch, pulling the next pane in a row back over this one.
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
                child.spacing_mut().interact_size.y = side;
                super::power_toggle(&mut child, on)
            })
        },
        add_contents,
    )
}

/// The switch is at most as tall as the heading text, so it never makes the heading taller.
fn pane_switch_side(ui: &egui::Ui) -> f32 {
    (ui.text_style_height(&egui::TextStyle::Body) + 2.0).min(ui.spacing().interact_size.y)
}

/// [`titled_pane_with`] whose heading row ends in whatever `header` draws, given the outer
/// `ui`, the heading text's rect and the pane's rect (a child `Ui`, never `ui.put`; see the
/// switch above). The returned value is `header`'s.
pub(crate) fn titled_pane_headed<R, H>(
    ui: &mut egui::Ui,
    title: &str,
    options: PaneOptions,
    header: impl FnOnce(&mut egui::Ui, egui::Rect, egui::Rect) -> H,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Rect, H, Option<R>) {
    let PaneOptions {
        min_height,
        fixed_width,
        state,
        switch: switch_on,
        foldable,
        folded_title,
        fold_key,
        lit,
        takes_input_when_inactive,
    } = options;
    let fold_key = fold_key.unwrap_or(title);
    let fold_id = ui.make_persistent_id(("pane_fold", fold_key));
    let open = !foldable || pane_is_open(ui, fold_key);
    let lead = if foldable { PANE_FOLD_LEAD } else { 0.0 };
    let side = pane_switch_side(ui);
    let room = if switch_on.is_some() && fixed_width.is_none() {
        PANE_SWITCH_GAP + side
    } else {
        0.0
    };
    let (rect, (heading, ret)) = styled_pane_in_state(
        ui,
        state,
        if open { min_height } else { 0.0 },
        fixed_width,
        |ui| {
            ui.vertical(|ui| {
                super::widget_state_scope_covering(ui, state, !takes_input_when_inactive, |ui| {
                    // So `ui.min_rect().width()` is the content width in a
                    // fixed-width pane too, for content that spans it.
                    if fixed_width.is_some() {
                        ui.set_min_width(ui.available_width());
                    }
                    let shown = if open {
                        title
                    } else {
                        folded_title.unwrap_or(title)
                    };
                    let heading = pane_heading_with_room(ui, shown, room, lead, lit);
                    let ret = if !open {
                        None
                    } else if let Some(on) = switch_on {
                        Some(super::widget_state_scope(
                            ui,
                            super::WidgetState::active_if(on),
                            add_contents,
                        ))
                    } else if takes_input_when_inactive {
                        // Greyed visuals, active state: the controls work as on a bypassed
                        // generic slot.
                        Some(super::with_state_active(|| add_contents(ui)))
                    } else {
                        Some(add_contents(ui))
                    };
                    (heading, ret)
                })
            })
            .inner
        },
    );
    let switch = header(ui, heading.text, rect);
    if foldable {
        let row = egui::Rect::from_min_max(
            egui::pos2(heading.left, heading.text.top()),
            egui::pos2(
                rect.max.x - PANE_RIGHT_MARGIN - if switch_on.is_some() { side } else { 0.0 },
                heading.text.bottom(),
            ),
        );
        let click = ui.interact(
            row,
            ui.make_persistent_id(("pane_fold_click", title)),
            egui::Sense::click(),
        );
        if click.clicked() {
            ui.data_mut(|d| d.insert_temp(fold_id, !open));
            ui.ctx().request_repaint();
        }
        let centre = egui::pos2(
            heading.left + super::FOLD_TRIANGLE_HALF + 1.0,
            heading.text.center().y,
        );
        super::paint_fold_triangle(ui, centre, !open, click.hovered());
    }
    heading.finish_in_pane(ui, rect);
    (rect, switch, ret)
}

/// The inner width a [`titled_pane`] needs to fit both `title` and
/// content `content_width` wide; add `pane_horizontal_margins()` for its
/// `fixed_width`.
pub(crate) fn titled_pane_inner_width(ui: &egui::Ui, title: &str, content_width: f32) -> f32 {
    pane_heading_width(ui, title).max(content_width).ceil()
}

/// A pane's left plus right content margin.
pub(crate) const fn pane_horizontal_margins() -> f32 {
    PANE_LEFT_MARGIN + PANE_RIGHT_MARGIN
}

/// One "label ... knob" row `width` wide: the label flush left, the knob
/// flush right, both vertically centred on the knob. Self-bounding (an
/// exact-size allocation, section 1), so it's safe in any pane.
#[allow(clippy::too_many_arguments)]
pub(crate) fn label_knob_row(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
    width: f32,
) -> LabelKnobRow {
    label_knob_row_with(ui, label, salt, control, size, format, width, false).0
}

/// [`label_knob_row`] that also hands back the knob's response (for a
/// hover text) and, with `bipolar`, draws the Pan knob's centre-origin
/// arc (no arc at the range's midpoint) through `pan_knob_control_ui`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn label_knob_row_with(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
    width: f32,
    bipolar: bool,
) -> (LabelKnobRow, egui::Response) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, size.px()), egui::Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let label = row.label(label).rect;
    let id = egui::Id::new(salt);
    let response = row
        .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if bipolar {
                pan_knob_control_ui(ui, id, control, size, format)
            } else {
                knob_control_ui(ui, id, control, size, format)
            }
        })
        .inner;
    let knob = response.rect;
    (LabelKnobRow { rect, label, knob }, response)
}

/// Where [`label_knob_row`] put its row, label and knob; read by the
/// panels' layout tests.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct LabelKnobRow {
    pub(crate) rect: egui::Rect,
    pub(crate) label: egui::Rect,
    pub(crate) knob: egui::Rect,
}

/// The row width [`label_knob_row`] needs for the widest of `labels`
/// beside a `size` knob, with a clear gap between them.
pub(crate) fn label_knob_row_width(ui: &egui::Ui, labels: &[&str], size: KnobSize) -> f32 {
    const LABEL_KNOB_GAP: f32 = 12.0;
    let widest = labels
        .iter()
        .map(|label| text_width(ui, label, egui::TextStyle::Body))
        .fold(0.0, f32::max);
    (widest + LABEL_KNOB_GAP + size.px()).ceil()
}

/// Test support: every horizontal accent-coloured rule in `shapes` (a
/// pane heading's underline) lies inside the inner area of some pane,
/// a pane being an accent-filled rect (`styled_pane`'s plate). Returns
/// how many rules it checked.
#[cfg(test)]
pub(crate) fn assert_heading_rules_fit_their_panes(
    shapes: &[egui::epaint::ClippedShape],
    accent: egui::Color32,
) -> usize {
    let mut plates = Vec::new();
    let mut rules = Vec::new();
    fn walk(
        shape: &egui::Shape,
        accent: egui::Color32,
        plates: &mut Vec<egui::Rect>,
        rules: &mut Vec<[egui::Pos2; 2]>,
    ) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, accent, plates, rules)),
            egui::Shape::Rect(r) if r.fill == accent => plates.push(r.rect),
            egui::Shape::LineSegment { points, stroke }
                if stroke.color == accent && (points[0].y - points[1].y).abs() < 0.01 =>
            {
                rules.push(*points)
            }
            _ => {}
        }
    }
    for clipped in shapes {
        walk(&clipped.shape, accent, &mut plates, &mut rules);
    }
    for [a, b] in &rules {
        let (left, right) = (a.x.min(b.x), a.x.max(b.x));
        let fits = plates.iter().any(|p| {
            left >= p.min.x + PANE_LEFT_MARGIN - 0.5
                && right <= p.max.x - PANE_RIGHT_MARGIN + 0.5
                && a.y > p.min.y
                && a.y < p.max.y
        });
        assert!(
            fits,
            "heading rule {left}..{right} at y={} fits no pane's inner width; panes: {plates:?}",
            a.y
        );
    }
    rules.len()
}

#[cfg(test)]
mod titled_pane_tests {
    use super::*;

    fn shapes_of(
        draw: impl FnOnce(&mut egui::Ui),
    ) -> (Vec<egui::epaint::ClippedShape>, egui::Color32) {
        let ctx = crate::fonts::context();
        let mut draw = Some(draw);
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.set_width(3000.0);
                if let Some(draw) = draw.take() {
                    ui.horizontal(draw);
                }
            });
        });
        (out.shapes, ctx.global_style().visuals.selection.bg_fill)
    }

    /// An inactive pane whose content takes input keeps the greyed look but its content reads
    /// the state as Active (knob menus, pill hover), where an ordinary inactive pane does not.
    #[test]
    fn an_uncovered_inactive_pane_reads_active_in_its_content() {
        for (takes_input, content_state) in [
            (false, super::super::WidgetState::Inactive),
            (true, super::super::WidgetState::Active),
        ] {
            let mut seen = None;
            let options = PaneOptions {
                state: super::super::WidgetState::Inactive,
                takes_input_when_inactive: takes_input,
                ..Default::default()
            };
            shapes_of(|ui| {
                titled_pane_with(ui, "Space", options, |_| {
                    seen = Some(super::super::WidgetState::current());
                });
            });
            assert_eq!(seen, Some(content_state), "takes input: {takes_input}");
        }
    }

    /// The bug this widget fixes: in a content-sized pane, a rule as wide
    /// as `available_width()` ran on to the window's edge.
    #[test]
    fn the_rule_spans_a_content_sized_pane_not_the_window() {
        let mut rect = egui::Rect::NOTHING;
        let (shapes, accent) = shapes_of(|ui| {
            rect = titled_pane(ui, "Space", 0.0, None, |ui| {
                ui.allocate_exact_size(egui::vec2(150.0, 20.0), egui::Sense::hover());
            })
            .0;
        });
        assert_eq!(assert_heading_rules_fit_their_panes(&shapes, accent), 1);
        assert!(rect.width() < 200.0, "{rect:?}");
    }

    #[test]
    fn the_rule_fits_a_fixed_width_pane_with_a_longer_title() {
        let (shapes, accent) = shapes_of(|ui| {
            let title = "A rather long heading";
            let fitting = titled_pane_inner_width(ui, title, 0.0) + pane_horizontal_margins();
            titled_pane(ui, title, 0.0, Some(fitting), |_| {});
            titled_pane(ui, "Short", 0.0, Some(160.0), |_| {});
        });
        assert_eq!(assert_heading_rules_fit_their_panes(&shapes, accent), 2);
    }

    /// A rule run on past its pane is what the checker exists to catch.
    #[test]
    #[should_panic(expected = "fits no pane")]
    fn a_rule_overrunning_its_pane_is_caught() {
        let (shapes, accent) = shapes_of(|ui| {
            styled_pane(ui, 0.0, None, |ui| {
                ui.vertical(|ui| {
                    let right = ui.available_rect_before_wrap().right();
                    pane_heading(ui, "Space").finish(ui, right);
                });
            });
        });
        assert_heading_rules_fit_their_panes(&shapes, accent);
    }

    #[test]
    fn a_pane_heading_is_light_grey_and_its_rule_the_accent() {
        let (shapes, accent) = shapes_of(|ui| {
            titled_pane(ui, "Space", 0.0, None, |_| {});
        });
        let text_color = shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "SPACE" => {
                Some(t.galley.job.sections[0].format.color)
            }
            _ => None,
        });
        assert_eq!(text_color, Some(crate::theme::palette().selection_stroke));
        assert_eq!(assert_heading_rules_fit_their_panes(&shapes, accent), 1);
    }

    #[test]
    fn a_label_knob_row_puts_the_label_left_and_the_knob_right() {
        let control = effects::EffectControl::new(
            "Size".to_string(),
            std::sync::Arc::new(crate::atomic_value::AtomicF32::new(1.0)),
            0.0,
            2.0,
            1.0,
        );
        let ctx = crate::fonts::context();
        let mut rows = Vec::new();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.set_width(3000.0);
                let width = label_knob_row_width(ui, &["Size", "Modulation"], KnobSize::M);
                for label in ["Size", "Modulation"] {
                    rows.push(label_knob_row(
                        ui,
                        label,
                        label,
                        &control,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "",
                        },
                        width,
                    ));
                }
            });
        });
        for row in &rows {
            assert!((row.label.left() - row.rect.left()).abs() < 0.5, "{row:?}");
            assert!((row.knob.right() - row.rect.right()).abs() < 0.5, "{row:?}");
            assert!(row.label.right() < row.knob.left(), "{row:?}");
            assert!(row.rect.width() < 200.0, "self-bounded: {row:?}");
        }
        assert_eq!(rows[0].knob.left(), rows[1].knob.left(), "knobs line up");
    }
}

/// What [`push_to_floor`] leaves under its content: a pane whose own
/// content fills it exactly ends this much above the floor once pushed.
pub(crate) const PUSH_TO_FLOOR_SLACK: f32 = 1.0;

/// Pushes `add_contents` to the floor of the remaining vertical space
/// with a plain `add_space` gap. Not `Layout::bottom_up`: a bottom-up
/// region over-reports its height by ~10px in this egui version (probed
/// headlessly), which made panes grow past the card they should match.
pub(crate) fn push_to_floor(
    ui: &mut egui::Ui,
    content_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let gap = (ui.available_height() - content_height - PUSH_TO_FLOOR_SLACK).max(0.0);
    ui.add_space(gap);
    add_contents(ui);
}

/// Salt offset for [`on_floor`]'s measuring run (StyleGuide section 3), which
/// also runs inside a panel's own pane probes.
const FLOOR_PROBE_SALT: usize = 0x0f10_0e00;

/// An invisible child of `ui` over its remaining space, laid out left to
/// right, to measure what a pane would take without drawing it.
pub(crate) fn pane_probe(ui: &mut egui::Ui) -> egui::Ui {
    ui.new_child(
        egui::UiBuilder::new()
            .max_rect(ui.available_rect_before_wrap())
            .layout(egui::Layout::left_to_right(egui::Align::Min))
            .invisible(),
    )
}

/// Draws `add` (handed the salt to use) on the floor of `ui`'s remaining
/// height, its height measured first by an invisible run of `add`.
pub(crate) fn on_floor(ui: &mut egui::Ui, salt: usize, add: impl Fn(&mut egui::Ui, usize)) {
    let mut probe = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(ui.available_rect_before_wrap())
            .layout(*ui.layout())
            .invisible(),
    );
    add(&mut probe, salt.wrapping_add(FLOOR_PROBE_SALT));
    let height = probe.min_rect().height();
    push_to_floor(ui, height, |ui| add(ui, salt));
}

/// The standard pill for a button or a two-state toggle in a plugin
/// panel: borderless, the accent fill with white text while `selected`,
/// the muted accent on hover, `extreme_bg_color` otherwise (the Triadic
/// Synth's Off/FM/AM/RM look). Inside an inactive
/// [`super::widget_state_scope`] it loses the accent and takes no input.
/// New panels use this (or [`super::toggle_pill`] for an on/off param).
pub(crate) fn button_pill(
    ui: &mut egui::Ui,
    text: &str,
    selected: bool,
    width: f32,
) -> egui::Response {
    pill_button_look(ui, text, selected, width)
}

/// A hand-painted pill `width` wide.
pub(crate) fn pill_button_look(
    ui: &mut egui::Ui,
    text: &str,
    selected: bool,
    width: f32,
) -> egui::Response {
    pill_button_look_font(ui, text, selected, width, crate::UI_FONT_SIZE)
}

/// [`pill_button_look`] with its label at `font_size` (the Triadic
/// Synth's small "wheel" toggle). Selected: the accent fill with white
/// text; hovered: the accent muted the way a
/// track row is ([`crate::theme::muted_accent`]).
pub(crate) fn pill_button_look_font(
    ui: &mut egui::Ui,
    text: &str,
    selected: bool,
    width: f32,
    font_size: f32,
) -> egui::Response {
    let lit = if selected {
        PillLit::Selected
    } else {
        PillLit::Off
    };
    pill_button_lit_font(ui, text, lit, width, font_size)
}

/// [`pill_button_look`] in any [`PillLit`] state.
pub(crate) fn pill_button_lit(
    ui: &mut egui::Ui,
    text: &str,
    lit: PillLit,
    width: f32,
) -> egui::Response {
    pill_button_lit_font(ui, text, lit, width, crate::UI_FONT_SIZE)
}

fn pill_button_lit_font(
    ui: &mut egui::Ui,
    text: &str,
    lit: PillLit,
    width: f32,
    font_size: f32,
) -> egui::Response {
    let accent = ui.visuals().selection.bg_fill;
    super::pill_core(
        ui,
        egui::vec2(width, PILL_HEIGHT),
        super::PillStyle::PANEL,
        lit,
        accent,
        true,
        |painter, rect, color| {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(font_size),
                color,
            );
        },
    )
}

/// A text's measured width in `font` on one line (StyleGuide 2: measure,
/// don't guess).
pub(crate) fn text_width_in_font(ui: &egui::Ui, text: &str, font: &egui::FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_string(), font.clone(), egui::Color32::WHITE)
        .size()
        .x
}

/// A text's measured width in text `style` on one line.
pub(crate) fn text_width(ui: &egui::Ui, text: &str, style: egui::TextStyle) -> f32 {
    text_width_in_font(ui, text, &style.resolve(ui.style()))
}

/// The widest of `labels` measured in `font`, plus `padding` in all,
/// never narrower than `min`.
pub(crate) fn pill_width_padded(
    ui: &egui::Ui,
    labels: &[&str],
    font: &egui::FontId,
    padding: f32,
    min: f32,
) -> f32 {
    labels
        .iter()
        .map(|label| text_width_in_font(ui, label, font) + padding)
        .fold(min, f32::max)
}

/// The width that fits the widest of `labels` in a pill (measured at the
/// pill's own font), never narrower than `PILL_WIDTH`.
/// A sized pill's padding before the breathing room was added on top.
const PILL_BASE_PAD: f32 = 8.0;

pub(crate) fn pill_width_for(ui: &egui::Ui, labels: &[&str]) -> f32 {
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    // The old 8 px plus two spaces of breathing room each side.
    let room = PILL_BASE_PAD + crate::fonts::text_breathing_room(ui.ctx(), &font);
    pill_width_padded(ui, labels, &font, 2.0 * room, PILL_WIDTH)
}

/// Like [`pill_width_for`] but tighter: the base padding plus one breathing
/// room in all (half per side), and no `PILL_WIDTH` floor, for dense rows.
pub(crate) fn pill_width_tight(ui: &egui::Ui, labels: &[&str]) -> f32 {
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    let room = crate::fonts::text_breathing_room(ui.ctx(), &font);
    pill_width_padded(ui, labels, &font, PILL_BASE_PAD + room, 0.0)
}

/// A row of `width`-wide [`button_pill`]s in the current layout, `lit` the one
/// shown selected, `tips` the hover text of each (a shorter slice leaves
/// the rest without). Returns the pill clicked this frame.
pub(crate) fn pill_row(
    ui: &mut egui::Ui,
    labels: &[&str],
    lit: Option<usize>,
    width: f32,
    tips: &[&str],
) -> Option<usize> {
    let mut clicked = None;
    for (i, label) in labels.iter().enumerate() {
        let mut response = button_pill(ui, label, lit == Some(i), width);
        if let Some(tip) = tips.get(i) {
            response = response.on_hover_text(*tip);
        }
        if response.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// A checkbox whose trailing label text stays the plain neutral text
/// color, not the plugin's own accent. `egui::Checkbox`'s own label
/// reads `Visuals::text_color()`, which resolves per-response-state to
/// `widgets.{inactive,hovered,active}.fg_stroke.color` -- the exact
/// fields the accent takeover repurposes for knob rings and pill
/// borders, so an ordinary `ui.checkbox` picked up the accent on its
/// text as an unwanted side effect. Reported live, not specific to one
/// panel -- every checkbox in every plugin panel goes through this now.
///
/// An empty `label` is the box alone (its caption drawn elsewhere): egui's empty-text
/// checkbox would still lay out an empty galley.
pub(crate) fn checkbox_ui(ui: &mut egui::Ui, checked: &mut bool, label: &str) -> egui::Response {
    if label.is_empty() {
        return ui.add(egui::Checkbox::without_text(checked)); // not a pill: the house neutral checkbox itself
    }
    let neutral = ui.visuals().widgets.noninteractive.fg_stroke.color;
    ui.checkbox(checked, egui::RichText::new(label).color(neutral)) // not a pill: the house neutral checkbox itself
}

/// Space above a main pane's heading (Browser, Tracks, Mixer).
pub(crate) const MAIN_PANE_HEADER_TOP_PAD: f32 = 4.0;
/// What `ui.separator()` allocates (egui's default), its line drawn in the middle.
const SEPARATOR_SPACING: f32 = 6.0;

/// What a main pane's header draws on the title's line: its left x and the drawing.
pub(crate) type HeaderTrailing<'a> = (f32, &'a mut dyn FnMut(&mut egui::Ui));

/// The heading every main pane starts with (Tracks, Mixer): the top pad, the title and the
/// separator line under it. Returns the line's y. The Browser has no line but starts its
/// tab strip at that same y (`main_pane_header_line_offset`), so they can't drift apart.
///
/// `trailing` draws more on the title's line, its left edge at the given x (never over the title). It is laid out
/// beside the title without growing the line, so the separator stays where the Browser expects.
pub(crate) fn main_pane_header(
    ui: &mut egui::Ui,
    title: &str,
    trailing: Option<HeaderTrailing<'_>>,
) -> f32 {
    ui.add_space(MAIN_PANE_HEADER_TOP_PAD);
    let label = ui.strong(title).rect;
    if let Some((x, draw)) = trailing {
        let height = ui.spacing().interact_size.y;
        let left = x.max(label.right() + ui.spacing().item_spacing.x);
        let band = egui::Rect::from_min_max(
            egui::pos2(left, label.center().y - height / 2.0),
            egui::pos2(
                ui.max_rect().right().max(left),
                label.center().y + height / 2.0,
            ),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(band)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        draw(&mut child);
    }
    ui.separator().rect.center().y
}

/// How far below a heading `main_pane_header` puts its separator line.
pub(crate) fn main_pane_header_line_offset(ui: &egui::Ui) -> f32 {
    ui.spacing().item_spacing.y + SEPARATOR_SPACING / 2.0
}

#[cfg(test)]
mod pill_room_tests {
    use super::*;

    /// A pill sized to its label has two spaces of the pill font each side, and egui's own
    /// buttons pad by the same amount.
    #[test]
    fn a_sized_pill_has_two_spaces_of_room_each_side_of_its_widest_label() {
        crate::ui::panel_probe::probe_frame(|ui| {
            let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
            let room = PILL_BASE_PAD + crate::fonts::text_breathing_room(ui.ctx(), &font);
            let label = "Ping-Pong Long Label";
            let text = text_width_in_font(ui, label, &font);
            assert_eq!(pill_width_for(ui, &[label, "x"]), text + 2.0 * room);
            let breathing = crate::fonts::text_breathing_room(ui.ctx(), &font);
            assert_eq!(
                ui.spacing().button_padding.x,
                crate::fonts::BUTTON_BASE_PAD + breathing
            );
        });
    }
}

#[cfg(test)]
mod pane_switch_tests {
    use super::*;

    fn run_pane(
        width: f32,
        fixed: Option<f32>,
        on: bool,
        events: Vec<egui::Event>,
    ) -> (egui::Rect, egui::Response, bool) {
        let ctx = crate::fonts::context();
        let mut out = None;
        let mut input = egui::RawInput {
            events,
            ..Default::default()
        };
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, 600.0),
        ));
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    let mut live = true;
                    let (rect, resp, ()) =
                        titled_pane_with_switch(ui, "Env", on, 0.0, fixed, |ui| {
                            live = !matches!(
                                crate::ui::widgets::WidgetState::current(),
                                crate::ui::widgets::WidgetState::Inactive
                            );
                            ui.allocate_exact_size(egui::vec2(120.0, 20.0), egui::Sense::hover());
                        });
                    out = Some((rect, resp, live));
                });
            });
        });
        out.unwrap()
    }

    #[test]
    fn the_heading_switch_toggles_and_the_content_follows() {
        let (rect, resp, live) = run_pane(600.0, Some(200.0), false, vec![]);
        assert!(!live, "content is inactive while off");
        assert!((resp.rect.right() - (rect.right() - PANE_RIGHT_MARGIN)).abs() < 1.0);
        let at = resp.rect.center();
        let click = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let ctx = crate::fonts::context();
        // Press and release across two frames on the same context.
        let mut clicked = false;
        for pressed in [false, true, false] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 600.0),
                )),
                events: if pressed {
                    vec![egui::Event::PointerMoved(at), click(true)]
                } else {
                    vec![click(false)]
                },
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (_, resp, ()) =
                            titled_pane_with_switch(ui, "Env", false, 0.0, Some(200.0), |_| {});
                        clicked |= resp.clicked();
                    });
                });
            });
        }
        assert!(clicked);
        let (_, _, live) = run_pane(600.0, Some(200.0), true, vec![]);
        assert!(live);
    }

    #[test]
    fn a_content_sized_pane_with_a_switch_does_not_balloon() {
        let (rect, resp, _) = run_pane(2000.0, None, true, vec![]);
        assert!(rect.width() < 400.0, "{rect:?}");
        assert!(
            resp.rect.right() <= rect.right(),
            "{rect:?} {:?}",
            resp.rect
        );
    }
}
