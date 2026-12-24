//! The notebook tab strip (requested live, with a sketch: "tabs that
//! look like tabs"): each tab an outline open at the bottom, rounded at
//! the top, on one baseline that runs under every inactive tab and stops
//! under the active one, so the active tab opens straight into the
//! content below and the others read as closed boxes behind it. One
//! call draws the whole strip, so the baseline is a single line with one
//! gap; neighbouring tabs touch and share one vertical border; the row's remaining width is
//! underlined too, so controls to the right of the tabs sit on the same
//! line.

use super::*;
use egui::emath::GuiRounding as _;

const TAB_CORNER_RADIUS: f32 = 6.0;
/// The padding a tab had before the breathing room was added on top (Bram: "two spaces
/// ... just a bit extra"), so the room is extra, not a replacement.
const TAB_BASE_PAD: f32 = 14.0;
const STROKE_WIDTH: f32 = crate::theme::BORDER_WIDTH;
/// The open tab's label (its underline carries the accent).
pub(crate) const BRIGHT_LABEL: egui::Color32 = egui::Color32::from_gray(225);
/// Room kept for rounding the borders to whole pixels (half a pixel at most, at 1x).
const SNAP_SLACK: f32 = 1.0;
/// Points on each rounded corner's quarter arc.
const ARC_STEPS: usize = 6;

/// A tab's padding each side of its label at full width: the old padding plus two spaces.
pub(crate) fn tab_pad(ctx: &egui::Context, font: &egui::FontId) -> f32 {
    TAB_BASE_PAD + crate::fonts::text_breathing_room(ctx, font)
}

/// The least a narrow row may squeeze that padding to: one space.
pub(crate) fn tab_pad_floor(ctx: &egui::Context, font: &egui::FontId) -> f32 {
    crate::fonts::text_breathing_room(ctx, font) / 2.0
}
/// A strip's own height where the row has none of its own (the Browser).
pub(crate) const TAB_STRIP_HEIGHT: f32 = 26.0;

/// What `tab_strip` drew: one response per tab (for a context menu on a
/// tab), which tab was clicked, and the baseline's place.
pub(crate) struct TabStrip {
    pub responses: Vec<egui::Response>,
    pub clicked: Option<usize>,
    /// The baseline's centre line.
    pub baseline_y: f32,
    /// The baseline's gap: the active tab's span.
    pub gap: egui::Rangef,
    /// The baseline's stroke, for a rule that continues it.
    pub line: egui::Stroke,
}

impl TabStrip {
    /// A full-width rule in the row below, standing in for `ui.separator()`: the same space,
    /// but drawn on the strip's baseline, in its stroke, and broken under the open tab so
    /// the tab and the rule are one line. Call it right after the strip's row.
    pub(crate) fn separator_below(&self, ui: &mut egui::Ui) -> egui::Rect {
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), SEPARATOR_SPACING),
            egui::Sense::hover(),
        );
        let (left, right) = (rect.left(), rect.right());
        let painter = ui.painter();
        if self.gap == egui::Rangef::NOTHING {
            painter.hline(left..=right, self.baseline_y, self.line);
        } else {
            painter.hline(left..=self.gap.min, self.baseline_y, self.line);
            painter.hline(self.gap.max..=right, self.baseline_y, self.line);
        }
        rect
    }
}

/// The space egui's `ui.separator()` takes (its line is centred in it).
const SEPARATOR_SPACING: f32 = 6.0;

/// The `TabStyle::foot` that carries tabs down to a `TabStrip::separator_below` in the row
/// under theirs: the layout's gap between the rows plus half the separator's space, plus the
/// half stroke the baseline sits above a tab's bottom edge.
pub(crate) fn foot_to_separator(ui: &egui::Ui) -> f32 {
    ui.spacing().item_spacing.y + SEPARATOR_SPACING / 2.0 + STROKE_WIDTH / 2.0
}

/// The baseline's stroke width, for a caller painting up to its top edge.
pub(crate) const TAB_STROKE_WIDTH: f32 = STROKE_WIDTH;

/// How `tab_strip_styled` colours a strip and how far its baseline runs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TabStyle {
    /// The open tab's label.
    pub selected_label: egui::Color32,
    /// The open tab's border.
    pub selected_border: egui::Color32,
    /// Every other tab's label.
    pub other: egui::Color32,
    /// Every other tab's border.
    pub other_border: egui::Color32,
    /// The baseline.
    pub line: egui::Color32,
    /// The baseline's horizontal extent.
    pub baseline: egui::Rangef,
    /// Each tab's own background, when the strip sits on a fill of its own
    /// (the plugin wrappers' grey bar): the colour of what the tabs open
    /// onto. `None` leaves the row's background.
    pub fill: Option<egui::Color32>,
    /// A tab that cannot be opened: drawn dimmed, no hover fill. The caller ignores its click
    /// and says why on its response's hover.
    pub inactive: Option<usize>,
    /// Points the tabs' outlines and the baseline run below the allocated height (the labels
    /// keep their place, centred in the allocated height), to meet a line under the row.
    pub foot: f32,
}

impl TabStyle {
    /// The window's plain colours (what `tab_strip` draws in) with the baseline over `baseline`.
    pub(crate) fn plain(
        ui: &egui::Ui,
        accent: Option<egui::Color32>,
        baseline: egui::Rangef,
    ) -> Self {
        let text = ui.visuals().text_color();
        // Outlines and the baseline in the window's own line colour, so the strip
        // blends in with egui's separators and frames.
        let line = ui.visuals().widgets.noninteractive.bg_stroke.color;
        Self {
            selected_label: accent.unwrap_or(text),
            selected_border: line,
            other: ui.visuals().weak_text_color(),
            other_border: line,
            line,
            baseline,
            fill: None,
            inactive: None,
            foot: 0.0,
        }
    }
}

/// How much of an inactive tab's colour is left.
const INACTIVE_TAB_STRENGTH: f32 = 0.5;

/// The width of a strip of `labels` at full padding: for a baseline that runs under the tabs
/// only.
pub(crate) fn tab_strip_width(ui: &egui::Ui, labels: &[&str]) -> f32 {
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    let pad = tab_pad(ui.ctx(), &font);
    let text: f32 = labels
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap(label.to_string(), font.clone(), egui::Color32::PLACEHOLDER)
                .size()
                .x
        })
        .sum();
    text + labels.len() as f32 * 2.0 * pad + STROKE_WIDTH
}

/// Draws `labels` as a row of tabs `height` tall with `selected` open,
/// inside the current horizontal row. The baseline spans the row's whole
/// width. The open tab's label takes `accent` (passed explicitly, like the panels'
/// accent); its border stays the text colour. The open tab is painted last so its
/// border sits in front of its neighbours'.
pub(crate) fn tab_strip(
    ui: &mut egui::Ui,
    labels: &[&str],
    selected: usize,
    height: f32,
    accent: Option<egui::Color32>,
) -> TabStrip {
    // What is left of the row: a heading drawn before the strip in the same
    // row has taken its share.
    let row = ui.available_rect_before_wrap();
    let style = TabStyle::plain(ui, accent, row.x_range());
    tab_strip_styled(ui, labels, selected, height, style)
}

/// `tab_strip` with its colours and baseline extent given: a strip on a fill of its own.
pub(crate) fn tab_strip_styled(
    ui: &mut egui::Ui,
    labels: &[&str],
    selected: usize,
    height: f32,
    style: TabStyle,
) -> TabStrip {
    let row = ui.available_rect_before_wrap();
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    let pad = tab_pad(ui.ctx(), &font);
    let pad_floor = tab_pad_floor(ui.ctx(), &font);
    let galleys: Vec<_> = labels
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let (text_color, color) = if style.inactive == Some(i) {
                (
                    style.other.gamma_multiply(INACTIVE_TAB_STRENGTH),
                    style.other_border.gamma_multiply(INACTIVE_TAB_STRENGTH),
                )
            } else if i == selected {
                let label = if super::look::Look::current(ui.ctx()) == super::look::Look::Rich {
                    BRIGHT_LABEL
                } else {
                    style.selected_label
                };
                (label, style.selected_border)
            } else {
                (style.other, style.other_border)
            };
            (
                ui.painter()
                    .layout_no_wrap(label.to_string(), font.clone(), text_color),
                color,
            )
        })
        .collect();
    // A narrow pane squeezes the padding rather than overflowing. Tabs share their
    // vertical borders, so the strip is one stroke wider than its tabs' pitches; snapping
    // the borders to whole pixels may push the last one out by half a pixel.
    let text_width: f32 = galleys.iter().map(|(g, _)| g.size().x).sum();
    let chrome = labels.len() as f32 * 2.0 * pad;
    // A narrow row squeezes the padding down to one space each side, never less.
    let squeeze = ((row.width() - STROKE_WIDTH - SNAP_SLACK - text_width) / chrome)
        .clamp(pad_floor / pad, 1.0);
    let pitches: Vec<f32> = galleys
        .iter()
        .map(|(g, _)| g.size().x + 2.0 * pad * squeeze)
        .collect();
    let total = pitches.iter().sum::<f32>() + STROKE_WIDTH;
    let (strip_rect, _) = ui.allocate_exact_size(egui::vec2(total, height), egui::Sense::hover());
    // Border x positions (line centres), snapped once: tab i runs from border i to
    // border i + 1, so neighbours draw the one same line.
    let mut exact = strip_rect.left() + STROKE_WIDTH / 2.0;
    let mut border = exact.round_to_pixels(ui.painter().pixels_per_point());
    let mut tabs = Vec::with_capacity(labels.len());
    for (i, ((galley, color), pitch)) in galleys.into_iter().zip(pitches).enumerate() {
        // Rounded from the exact running sum, so the error never accumulates.
        exact += pitch;
        let next = exact.round_to_pixels(ui.painter().pixels_per_point());
        let rect = egui::Rect::from_min_max(
            egui::pos2(border - STROKE_WIDTH / 2.0, strip_rect.top()),
            egui::pos2(next + STROKE_WIDTH / 2.0, strip_rect.bottom() + style.foot),
        );
        let response = ui.interact(
            rect,
            ui.id().with(("tab_strip_tab", i)),
            egui::Sense::click(),
        );
        tabs.push((rect, response, galley, color));
        border = next;
    }
    // The bottom edge of every tab: the baseline runs along it, half a
    // stroke inside the allocated height so nothing is clipped.
    let bottom = tabs
        .first()
        .map_or(row.bottom(), |(rect, ..)| rect.bottom())
        - STROKE_WIDTH / 2.0;
    let painter = ui.painter();
    let baseline_y = bottom.round_to_pixels(painter.pixels_per_point());
    let line = egui::Stroke::new(STROKE_WIDTH, style.line);
    let mut gap = egui::Rangef::NOTHING;
    let order = (0..tabs.len())
        .filter(|&i| i != selected)
        .chain((selected < tabs.len()).then_some(selected));
    for i in order {
        let (rect, response, galley, color) = &tabs[i];
        let open = i == selected;
        let outline = tab_outline(painter, *rect, baseline_y);
        // Filled up to the outline's own centre line, so the stroke covers the
        // fill's edge and nothing peeks out past the rounded corners.
        if let Some(fill) = style.fill {
            painter.add(egui::Shape::convex_polygon(
                outline.clone(),
                fill,
                egui::Stroke::NONE,
            ));
        }
        if response.hovered() && !open && style.inactive != Some(i) {
            painter.add(egui::Shape::convex_polygon(
                outline.clone(),
                ui.visuals().faint_bg_color,
                egui::Stroke::NONE,
            ));
        }
        let stroke = egui::Stroke::new(STROKE_WIDTH, *color);
        painter.add(egui::Shape::line(outline, stroke));
        // The label sits in the allocated height, not in the foot below it.
        let label = egui::Rect::from_center_size(
            rect.center() - egui::vec2(0.0, style.foot / 2.0),
            galley.size(),
        );
        painter.galley(label.min, galley.clone(), *color);
        if open {
            super::look::label_underline(
                painter,
                label,
                baseline_y,
                ui.visuals().selection.bg_fill,
            );
            gap = egui::Rangef::new(rect.left(), rect.right());
        }
    }
    let (left, right) = (style.baseline.min, style.baseline.max);
    if gap == egui::Rangef::NOTHING {
        painter.hline(left..=right, baseline_y, line);
    } else {
        painter.hline(left..=gap.min, baseline_y, line);
        painter.hline(gap.max..=right, baseline_y, line);
    }
    let clicked = tabs.iter().position(|(_, r, ..)| r.clicked());
    TabStrip {
        responses: tabs.into_iter().map(|(_, r, ..)| r).collect(),
        clicked,
        baseline_y,
        gap,
        line,
    }
}

/// A tab's outline from the baseline up its left side, over its two
/// rounded top corners and down its right side to the baseline again.
fn tab_outline(painter: &egui::Painter, rect: egui::Rect, baseline_y: f32) -> Vec<egui::Pos2> {
    let r = TAB_CORNER_RADIUS.min(rect.width() / 2.0);
    // The rect's sides are the borders' outer edges, already snapped by `tab_strip`.
    let left = rect.left() + STROKE_WIDTH / 2.0;
    let right = rect.right() - STROKE_WIDTH / 2.0;
    let top = rect.top().round_to_pixels(painter.pixels_per_point()) + STROKE_WIDTH / 2.0;
    let mut points = Vec::with_capacity(2 * ARC_STEPS + 4);
    points.push(egui::pos2(left, baseline_y));
    points.push(egui::pos2(left, top + r));
    let arc = |points: &mut Vec<egui::Pos2>, centre: egui::Pos2, from: f32, to: f32| {
        for k in 1..ARC_STEPS {
            let a = from + (to - from) * k as f32 / ARC_STEPS as f32;
            points.push(centre + r * egui::vec2(a.cos(), a.sin()));
        }
    };
    let pi = std::f32::consts::PI;
    arc(&mut points, egui::pos2(left + r, top + r), pi, 1.5 * pi);
    points.push(egui::pos2(left + r, top));
    points.push(egui::pos2(right - r, top));
    arc(
        &mut points,
        egui::pos2(right - r, top + r),
        1.5 * pi,
        2.0 * pi,
    );
    points.push(egui::pos2(right, top + r));
    points.push(egui::pos2(right, baseline_y));
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(selected: usize) -> (TabStrip, egui::Rect) {
        let ctx = crate::fonts::context();
        let mut out = None;
        let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let row = ui.max_rect();
                let strip = ui
                    .horizontal(|ui| {
                        tab_strip(ui, &["Tab A", "Tab B", "Tab C"], selected, 26.0, None)
                    })
                    .inner;
                out = Some((strip, row));
            });
        });
        out.unwrap()
    }

    /// Neighbouring tabs have no gap: the one stroke between them is both tabs' border,
    /// on a whole pixel, so it reads as one line in the same colour as before.
    fn assert_shared_borders(rects: &[egui::Rect]) {
        for pair in rects.windows(2) {
            let a = pair[0].right() - STROKE_WIDTH / 2.0;
            let b = pair[1].left() + STROKE_WIDTH / 2.0;
            assert_eq!(a, b, "borders differ: {pair:?}");
            assert_eq!(a, a.round(), "border not on a pixel: {a}");
        }
    }

    #[test]
    fn tab_underline_is_as_wide_as_its_label() {
        let ctx = crate::fonts::context();
        super::super::look::Look::set(&ctx, super::super::look::Look::Rich);
        let mut label_width = 0.0;
        let out = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                label_width = ui
                    .painter()
                    .layout_no_wrap(
                        "Tab B".into(),
                        egui::FontId::proportional(crate::UI_FONT_SIZE),
                        egui::Color32::WHITE,
                    )
                    .size()
                    .x;
                ui.horizontal(|ui| tab_strip(ui, &["Tab A", "Tab B"], 1, 26.0, None));
            });
        });
        super::super::look::Look::set(&ctx, super::super::look::Look::Flat);
        let accent = egui::Visuals::dark().selection.bg_fill;
        let bars: Vec<egui::Rect> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == accent && r.rect.height() == 1.0 => Some(r.rect),
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 1, "{bars:?}");
        assert!(
            (bars[0].width() - label_width).abs() < 0.01,
            "{bars:?} {label_width}"
        );
    }

    #[test]
    fn tabs_touch_with_no_gap_between_them() {
        let (strip, _) = draw(0);
        let rects: Vec<egui::Rect> = strip.responses.iter().map(|r| r.rect).collect();
        for pair in rects.windows(2) {
            // They overlap by exactly one stroke: that overlap is the shared border.
            assert_eq!(pair[0].right() - pair[1].left(), STROKE_WIDTH);
        }
    }

    #[test]
    fn every_tab_sits_on_the_one_baseline_and_only_the_open_one_breaks_it() {
        for selected in 0..3 {
            let (strip, row) = draw(selected);
            assert_eq!(strip.responses.len(), 3);
            let rects: Vec<egui::Rect> = strip.responses.iter().map(|r| r.rect).collect();
            for (i, rect) in rects.iter().enumerate() {
                assert!(
                    (rect.bottom() - strip.baseline_y).abs() <= STROKE_WIDTH,
                    "tab {i} bottom {} vs baseline {}",
                    rect.bottom(),
                    strip.baseline_y
                );
                assert_eq!(rect.height(), 26.0);
            }
            assert_shared_borders(&rects);
            assert_eq!(
                strip.gap,
                egui::Rangef::new(rects[selected].left(), rects[selected].right())
            );
            assert!(
                rects.last().unwrap().right() < row.right(),
                "the baseline runs on past the tabs"
            );
        }
    }

    #[test]
    fn the_outline_starts_and_ends_on_the_baseline_and_stays_inside_its_tab() {
        let ctx = crate::fonts::context();
        let painter = egui::Painter::new(ctx, egui::LayerId::background(), egui::Rect::EVERYTHING);
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(60.0, 26.0));
        let baseline_y = rect.bottom() - STROKE_WIDTH / 2.0;
        let points = tab_outline(&painter, rect, baseline_y);
        assert_eq!(points.first().unwrap().y, baseline_y);
        assert_eq!(points.last().unwrap().y, baseline_y);
        for p in &points {
            assert!(rect.expand(0.01).contains(*p), "{p:?} outside {rect:?}");
        }
        let top = points.iter().map(|p| p.y).fold(f32::MAX, f32::min);
        assert!(top >= rect.top(), "top {top} above the tab");
    }

    #[test]
    fn the_browser_row_has_four_tabs_that_do_not_overlap_in_a_narrow_pane() {
        let ctx = crate::fonts::context();
        let mut out = None;
        let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::Panel::left("probe")
                .exact_size(crate::ui::file_browser::BROWSER_MIN_WIDTH)
                .show_inside(ui, |ui| {
                    let row = ui.max_rect();
                    let strip = ui
                        .horizontal(|ui| {
                            tab_strip(
                                ui,
                                &crate::ui::file_browser::BROWSER_TAB_LABELS,
                                1,
                                TAB_STRIP_HEIGHT,
                                None,
                            )
                        })
                        .inner;
                    out = Some((strip, row));
                });
        });
        let (strip, row) = out.unwrap();
        assert_eq!(strip.responses.len(), 4);
        let rects: Vec<egui::Rect> = strip.responses.iter().map(|r| r.rect).collect();
        assert_shared_borders(&rects);
        assert!(rects.iter().all(|r| r.height() == TAB_STRIP_HEIGHT));
        assert_eq!(
            strip.gap,
            egui::Rangef::new(rects[1].left(), rects[1].right())
        );
        assert!(
            rects.last().unwrap().right() <= row.right() + 0.01,
            "tabs overflow the pane: {rects:?} {row:?}"
        );
    }

    /// The strip in a Browser-shaped panel (8 pt frame margin) of `width`: each tab's rect and
    /// the row it sits in.
    fn browser_strip(width: f32, labels: &[&str]) -> (Vec<egui::Rect>, egui::Rect) {
        let ctx = crate::fonts::context();
        let mut out = None;
        let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::Panel::left("probe")
                .exact_size(width)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(8)))
                .show_inside(ui, |ui| {
                    let row = ui.max_rect();
                    let strip = ui
                        .horizontal(|ui| tab_strip(ui, labels, 0, TAB_STRIP_HEIGHT, None))
                        .inner;
                    out = Some((strip.responses.iter().map(|r| r.rect).collect(), row));
                });
        });
        out.unwrap()
    }

    /// The narrowest panel width at which every tab still has half its natural padding
    /// (a tab is its text plus two spaces times the squeeze) and nothing overflows.
    /// The narrowest row at which every tab still keeps `pad_kept` of padding each side.
    fn width_with_padding(labels: &[&str], pad_kept: f32) -> f32 {
        let ctx = crate::fonts::context();
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        let lost_each_side = tab_pad(&ctx, &font) - pad_kept;
        let (natural, _) = browser_strip(2000.0, labels);
        let mut width = 100.0;
        loop {
            let (rects, row) = browser_strip(width, labels);
            let half_padded = rects
                .iter()
                .zip(&natural)
                .all(|(r, full)| r.width() >= full.width() - 2.0 * lost_each_side - 0.5);
            if half_padded && rects.last().unwrap().right() <= row.right() + 0.01 {
                return width;
            }
            width += 1.0;
        }
    }

    /// The Browser's minimum width keeps all four tabs inside the row with at least the
    /// floor of their padding (one space each side), and is not wasteful.
    #[test]
    fn the_last_tab_fits_the_browsers_minimum_width() {
        use crate::ui::file_browser::{BROWSER_MIN_WIDTH, BROWSER_TAB_LABELS};
        assert_eq!(BROWSER_TAB_LABELS.len(), 4);
        let ctx = crate::fonts::context();
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        let tightest = width_with_padding(&BROWSER_TAB_LABELS, tab_pad_floor(&ctx, &font));
        assert!(
            tightest <= BROWSER_MIN_WIDTH,
            "the tab strip does not fit at the Browser's minimum width (needs {tightest})"
        );
        let (rects, row) = browser_strip(BROWSER_MIN_WIDTH, &BROWSER_TAB_LABELS);
        assert!(
            rects.last().unwrap().right() <= row.right() + 0.01,
            "the last tab overflows: {rects:?} {row:?}"
        );
        // Not wasteful either: a little narrower is cramped.
        assert!(tightest > BROWSER_MIN_WIDTH - 10.0, "needs only {tightest}");
    }

    /// A tab is its label plus two spaces of the tab font each side, measured.
    #[test]
    fn a_tab_has_two_spaces_of_room_each_side_of_its_label() {
        let ctx = crate::fonts::context();
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        let two_spaces = tab_pad(&ctx, &font);
        let text = ctx.fonts_mut(|f| {
            f.layout_no_wrap("Tab A".into(), font.clone(), egui::Color32::WHITE)
                .size()
                .x
        });
        let (strip, _) = draw(0);
        let width = strip.responses[0].rect.width();
        assert!(
            (width - (text + 2.0 * two_spaces + STROKE_WIDTH)).abs() <= 1.0,
            "tab {width}, label {text}, room {two_spaces}"
        );
    }

    /// However narrow the row, a tab keeps one space each side of its label.
    #[test]
    fn a_squeezed_tab_never_has_less_than_one_space_each_side() {
        let ctx = crate::fonts::context();
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        let one_space = crate::fonts::text_breathing_room(&ctx, &font) / 2.0;
        let labels = ["Samples", "Instruments", "Effects", "Clips"];
        let (rects, _) = browser_strip(60.0, &labels);
        for (rect, label) in rects.iter().zip(labels) {
            let text = ctx.fonts_mut(|f| {
                f.layout_no_wrap(label.into(), font.clone(), egui::Color32::WHITE)
                    .size()
                    .x
            });
            assert!(
                rect.width() - STROKE_WIDTH + 1.0 >= text + 2.0 * one_space,
                "{label}: tab {} for text {text}",
                rect.width()
            );
        }
    }

    /// The tab outlines (stroked paths) in paint order, and the label colours.
    fn paint(
        selected: usize,
        accent: Option<egui::Color32>,
    ) -> (Vec<egui::Rect>, Vec<Vec<egui::Pos2>>, Vec<egui::Color32>) {
        let ctx = crate::fonts::context();
        let mut rects = Vec::new();
        let out = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let strip = ui
                    .horizontal(|ui| {
                        tab_strip(ui, &["Tab A", "Tab B", "Tab C"], selected, 26.0, accent)
                    })
                    .inner;
                rects = strip.responses.iter().map(|r| r.rect).collect();
            });
        });
        let mut outlines = Vec::new();
        let mut colors = Vec::new();
        for s in &out.shapes {
            match &s.shape {
                egui::Shape::Path(l) if l.points.len() > 4 => outlines.push(l.points.clone()),
                egui::Shape::Text(t) => {
                    colors.push(t.galley.job.sections[0].format.color);
                }
                _ => {}
            }
        }
        (rects, outlines, colors)
    }

    #[test]
    fn the_selected_tab_is_painted_last_so_its_border_is_in_front() {
        for selected in 0..3 {
            let (rects, outlines, _) = paint(selected, None);
            assert_eq!(outlines.len(), 3);
            let last = outlines.last().unwrap();
            let mid = last.iter().map(|p| p.x).sum::<f32>() / last.len() as f32;
            assert!(
                rects[selected].x_range().contains(mid)
                    && rects.iter().enumerate().all(|(i, r)| i == selected
                        || (mid - r.center().x).abs() > (mid - rects[selected].center().x).abs()),
                "selected {selected}: last outline centred at {mid}, tabs {rects:?}"
            );
        }
    }

    #[test]
    fn only_the_selected_label_takes_the_accent() {
        let accent = egui::Color32::from_rgb(10, 200, 30);
        let (_, _, colors) = paint(1, Some(accent));
        assert_eq!(colors.iter().filter(|c| **c == accent).count(), 1);
        // Paint order: tabs 0 and 2, then the selected one last.
        assert_eq!(*colors.last().unwrap(), accent);
        let (_, _, plain) = paint(1, None);
        assert!(!plain.contains(&accent));
    }

    /// A filled tab (the plugin wrappers') is filled up to its outline's own points, so
    /// the outline covers the fill's edge, corners included; the outline takes the
    /// window's line colour.
    #[test]
    fn a_tabs_fill_matches_its_outline_and_the_outline_is_the_line_colour() {
        let ctx = crate::fonts::context();
        let fill = egui::Color32::from_rgb(1, 2, 3);
        let mut line = egui::Color32::TRANSPARENT;
        let output = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                line = ui.visuals().widgets.noninteractive.bg_stroke.color;
                let row = ui.max_rect();
                ui.horizontal(|ui| {
                    let style = TabStyle {
                        selected_label: egui::Color32::WHITE,
                        selected_border: line,
                        other: egui::Color32::GRAY,
                        other_border: line,
                        line,
                        baseline: row.x_range(),
                        fill: Some(fill),
                        inactive: None,
                        foot: 0.0,
                    };
                    tab_strip_styled(ui, &["Tab A", "Tab B"], 0, 26.0, style)
                });
            });
        });
        let mut fills = Vec::new();
        let mut outlines = Vec::new();
        for clipped in &output.shapes {
            if let egui::Shape::Path(p) = &clipped.shape {
                if p.fill == fill {
                    fills.push(p.points.clone());
                } else if p.stroke.width > 0.0 {
                    assert_eq!(p.stroke.color, egui::epaint::ColorMode::Solid(line));
                    outlines.push(p.points.clone());
                }
            }
        }
        assert_eq!(fills.len(), 2);
        assert_eq!(fills, outlines);
    }

    /// What a strip with `foot` painted: the allocated height, the outlines' lowest point,
    /// the baseline's y and where the first label's text starts.
    fn with_foot(foot: f32) -> (f32, f32, f32, f32) {
        let ctx = crate::fonts::context();
        let (mut height, mut baseline) = (0.0, 0.0);
        let out = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let row = ui.max_rect();
                let row_ui = ui.horizontal(|ui| {
                    let style = TabStyle {
                        foot,
                        ..TabStyle::plain(ui, None, row.x_range())
                    };
                    tab_strip_styled(ui, &["Tab A", "Tab B"], 0, 26.0, style)
                });
                height = row_ui.response.rect.height();
                baseline = row_ui.inner.baseline_y;
            });
        });
        let mut lowest = f32::MIN;
        let mut text_y = 0.0;
        for s in &out.shapes {
            match &s.shape {
                egui::Shape::Path(p) if p.points.len() > 4 => {
                    lowest = p.points.iter().map(|p| p.y).fold(lowest, f32::max);
                }
                egui::Shape::Text(t) => text_y = t.pos.y,
                _ => {}
            }
        }
        (height, lowest, baseline, text_y)
    }

    #[test]
    fn a_foot_runs_the_outlines_and_the_baseline_lower_and_moves_nothing_else() {
        let (height, lowest, baseline, text_y) = with_foot(0.0);
        let (foot_height, foot_lowest, foot_baseline, foot_text_y) = with_foot(7.0);
        assert_eq!(foot_height, height, "the row does not grow");
        assert!(
            (foot_lowest - lowest - 7.0).abs() < 1.0,
            "{lowest} -> {foot_lowest}"
        );
        assert!(
            (foot_baseline - baseline - 7.0).abs() < 1.0,
            "{baseline} -> {foot_baseline}"
        );
        assert_eq!(foot_text_y, text_y, "the label keeps its place");
    }
}
