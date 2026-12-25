//! The plugin wrapper bar's pickers, menu and hover texts above a docked
//! native GUI.
//! A docked GUI is an X11 child window over the wrapper's own GL surface, so
//! anything egui paints below the bar lands under it, unseen. While one is
//! docked the bar draws them in a small borderless, always-on-top OS window
//! of its own (`overlay_window`); otherwise they stay egui's popup and tooltip.

use super::window_placement::STARTS_HIDDEN;
use eframe::egui;

/// Where a wrapper bar draws its picker and hover texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BarLayer {
    /// egui's own popup and tooltip, in the wrapper's window.
    Plain,
    /// An OS window of their own, above the docked plugin GUI.
    /// `plugin_focused`: the plugin GUI has the input focus; a click into it
    /// while the picker is open closes the picker.
    Overlay { plugin_focused: bool },
}

impl BarLayer {
    /// `native_docked`: the Native tab shows a plugin GUI embedded in the wrapper.
    pub(super) fn for_wrapper(native_docked: bool, plugin_focused: bool) -> Self {
        if native_docked {
            Self::Overlay { plugin_focused }
        } else {
            Self::Plain
        }
    }
}

/// The overlay's own id for the picker or hover text `id`: its viewport and,
/// headless (an embedded viewport), its area.
pub(super) fn overlay_id(id: egui::Id) -> egui::Id {
    id.with("wrapper_overlay")
}

/// `response`'s hover text on `layer`. The overlay shows after egui's own
/// tooltip delay, below the control, and lets the pointer through.
pub(super) fn hover_text(
    response: egui::Response,
    layer: BarLayer,
    text: impl Into<String>,
) -> egui::Response {
    if layer == BarLayer::Plain {
        return response.on_hover_text(text.into());
    }
    let ctx = response.ctx.clone();
    let since_id = response.id.with("overlay_hover_since");
    if !response.hovered() || ctx.input(|i| i.pointer.any_down()) {
        ctx.data_mut(|d| d.remove::<f64>(since_id));
        return response;
    }
    let now = ctx.input(|i| i.time);
    let since = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(since_id, || now));
    let delay = f64::from(ctx.global_style().interaction.tooltip_delay);
    if now - since < delay {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(delay - (now - since)));
        return response;
    }
    let text = text.into();
    let font = egui::TextStyle::Body.resolve(&ctx.global_style());
    let wrap = ctx.global_style().spacing.tooltip_width;
    let galley = ctx.fonts_mut(|f| f.layout(text.clone(), font, egui::Color32::WHITE, wrap));
    // A point of slack, so the label never wraps one word early.
    let size = galley.size() + egui::vec2(1.0, 0.0);
    let anchor = response.rect.left_bottom() + egui::vec2(0.0, super::widgets::POPUP_GAP);
    overlay_window(
        &ctx,
        response.id,
        anchor,
        size,
        OverlayKind::Tooltip,
        |ui| {
            ui.label(text);
        },
    );
    response
}

/// One row of a bar picker: an entry to pick, a row only to read (`inert`)
/// or a separator line.
#[derive(Clone)]
pub(super) struct PickerItem {
    text: egui::RichText,
    selected: bool,
    pickable: bool,
    separator: bool,
}

impl PickerItem {
    /// An entry to pick, shown highlighted while `selected`.
    pub(super) fn new(text: impl Into<egui::RichText>, selected: bool) -> Self {
        Self {
            text: text.into(),
            selected,
            pickable: true,
            separator: false,
        }
    }

    /// The same row, only to read: a click on it picks nothing.
    pub(super) fn inert(mut self) -> Self {
        self.pickable = false;
        self
    }

    /// A separator line between groups of rows.
    pub(super) fn separator() -> Self {
        Self {
            separator: true,
            ..Self::new("", false).inert()
        }
    }
}

/// `widgets::picker_popup` on `layer`: one row per item, below `anchor`, at
/// least `min_width` wide, open while `popup_id` is egui's open popup. Returns
/// the index of the entry picked.
pub(super) fn bar_picker(
    ui: &egui::Ui,
    layer: BarLayer,
    popup_id: egui::Id,
    anchor: &egui::Response,
    min_width: f32,
    items: &[PickerItem],
) -> Option<usize> {
    let BarLayer::Overlay { plugin_focused } = layer else {
        return super::widgets::picker_popup(popup_id, anchor, min_width, |ui| {
            picker_rows(ui, popup_id, items)
        })
        .flatten();
    };
    let pos = anchor.rect.left_bottom() + egui::vec2(0.0, super::widgets::POPUP_GAP);
    overlay_list(
        ui.ctx(),
        plugin_focused,
        popup_id,
        anchor.rect,
        pos,
        min_width,
        items,
    )
}

/// `items` in the overlay with its content's top-left at `pos`, while
/// `popup_id` is egui's open popup; the index of the entry picked. Closes on
/// a pick, on Escape, on a press anywhere in the wrapper outside it and
/// `keep_open` (the control that opened it) and when the plugin GUI takes
/// the focus while it is open.
pub(super) fn overlay_list(
    ctx: &egui::Context,
    plugin_focused: bool,
    popup_id: egui::Id,
    keep_open: egui::Rect,
    pos: egui::Pos2,
    min_width: f32,
    items: &[PickerItem],
) -> Option<usize> {
    if !egui::Popup::is_id_open(ctx, popup_id) {
        return None;
    }
    // Headless the overlay is an area in this window; a press there is its own.
    let shown = ctx.memory(|m| m.area_rect(overlay_id(popup_id)));
    let pressed_elsewhere = ctx.input(|i| {
        i.pointer.primary_pressed()
            && i.pointer
                .interact_pos()
                .is_some_and(|p| !keep_open.contains(p) && !shown.is_some_and(|r| r.contains(p)))
    });
    // Only a click into the plugin while open closes it: X11 focus may stay
    // in the plugin after a click on the pill, which must not close it at once.
    let focus_id = popup_id.with("plugin_focused_while_open");
    let was_focused = ctx.data_mut(|d| {
        let was = d.get_temp::<bool>(focus_id);
        d.insert_temp(focus_id, plugin_focused);
        was
    });
    let focus_taken = plugin_focused && was_focused == Some(false);
    let mut close = focus_taken || pressed_elsewhere || consume_escape(ctx);
    if was_focused.is_none() || close {
        let wrapper = ctx.input(|i| i.viewport().inner_rect);
        crate::embedded_gui::gui_debug!(
            "bar picker at {pos:?} in wrapper {wrapper:?}: close {close}, plugin took the focus \
             {focus_taken}, pressed elsewhere {pressed_elsewhere}"
        );
    }
    let mut picked = None;
    if !close {
        super::widgets::keep_popup_open(ctx, popup_id);
        let mut style = (*ctx.global_style()).clone();
        super::widgets::apply_menu_style(&mut style);
        let size = picker_size(ctx, &style, items, min_width);
        let out = overlay_window(ctx, popup_id, pos, size, OverlayKind::Dropdown, |ui| {
            *ui.style_mut() = style.clone();
            let picked = picker_rows(ui, popup_id, items);
            (picked, consume_escape(ui.ctx()))
        });
        if let Some((pick, escape)) = out {
            picked = pick;
            close = pick.is_some() || escape;
        }
    }
    if close {
        egui::Popup::close_all(ctx);
        ctx.data_mut(|d| d.remove::<bool>(focus_id));
    }
    picked
}

/// The picker's rows, full width; the index of the entry clicked. Tests
/// read where they were drawn under `row_probe_id(popup_id)`.
#[cfg_attr(not(test), allow(unused_variables))]
fn picker_rows(ui: &mut egui::Ui, popup_id: egui::Id, items: &[PickerItem]) -> Option<usize> {
    let mut picked = None;
    #[cfg(test)]
    let mut rects = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        if item.separator {
            let _separator = ui.separator();
            #[cfg(test)]
            rects.push(_separator.rect);
            continue;
        }
        let sense = if item.pickable {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        };
        // not a pill: menu entry
        let entry = egui::Button::new(item.text.clone())
            .selected(item.selected)
            .sense(sense)
            .min_size(egui::vec2(ui.available_width(), 0.0));
        let response = ui.add(entry);
        #[cfg(test)]
        rects.push(response.rect);
        if item.pickable && response.clicked() {
            picked = Some(i);
        }
    }
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(row_probe_id(popup_id), rects));
    picked
}

/// Tests only: where `popup_id`'s rows were drawn last, one rect per item.
#[cfg(test)]
pub(super) fn row_probe_id(popup_id: egui::Id) -> egui::Id {
    popup_id.with("bar_picker_rows")
}

/// The picker's content size in `style` (the menu style): the widest label
/// or `min_width`; one interact-size row per entry, a separator's own
/// spacing per separator.
fn picker_size(
    ctx: &egui::Context,
    style: &egui::Style,
    items: &[PickerItem],
    min_width: f32,
) -> egui::Vec2 {
    let font = egui::TextStyle::Button.resolve(style);
    let widest = ctx.fonts_mut(|f| {
        items
            .iter()
            .map(|item| {
                f.layout_no_wrap(
                    item.text.text().to_owned(),
                    font.clone(),
                    egui::Color32::WHITE,
                )
                .size()
                .x
            })
            .fold(0.0, f32::max)
    });
    let spacing = &style.spacing;
    // `egui::Separator`'s default spacing, its height in a vertical list.
    const SEPARATOR_HEIGHT: f32 = 6.0;
    let rows: f32 = items
        .iter()
        .map(|item| {
            if item.separator {
                SEPARATOR_HEIGHT
            } else {
                spacing.interact_size.y
            }
        })
        .sum();
    let gaps = (items.len() as f32 - 1.0).max(0.0) * spacing.item_spacing.y;
    egui::vec2(
        (widest + 2.0 * spacing.button_padding.x).max(min_width),
        rows + gaps,
    )
}

/// An Escape press in this viewport, taken so the editor's own Escape
/// (`EditorEscape`) does not close the window with the picker.
fn consume_escape(ctx: &egui::Context) -> bool {
    ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OverlayKind {
    Tooltip,
    Dropdown,
}

/// Where the overlay goes, in points of its own scale: `anchor` of the wrapper whose content
/// starts at `origin`, both in the wrapper's points. A new window takes the scale of the monitor
/// the system made it on, unknown (`None`) until it exists; the wrapper's is then the guess.
fn overlay_position(
    origin: egui::Pos2,
    anchor: egui::Pos2,
    wrapper_scale: f32,
    overlay_scale: Option<f32>,
) -> egui::Pos2 {
    (origin + anchor.to_vec2()) * (wrapper_scale / overlay_scale.unwrap_or(wrapper_scale))
}

/// Draws `add_contents`, `content_size` big, in a borderless always-on-top OS
/// window whose content's top-left is `anchor` in the calling viewport's
/// points. The builder is the same every frame while nothing moves, so egui
/// sends the window no command after its second frame. Headless (an embedded
/// viewport) it is an area at `anchor` instead. `None` only if egui ran no
/// pass of it.
fn overlay_window<R>(
    ctx: &egui::Context,
    id: egui::Id,
    anchor: egui::Pos2,
    content_size: egui::Vec2,
    kind: OverlayKind,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    let id = overlay_id(id);
    let frame = egui::Frame::popup(&ctx.global_style()).shadow(egui::epaint::Shadow::NONE);
    let size =
        content_size + frame.inner_margin.sum() + egui::Vec2::splat(2.0 * frame.stroke.width);
    // The calling viewport's content origin on screen (unknown headless), and both scales.
    let (origin, wrapper_scale, overlay_scale) = ctx.input(|i| {
        let overlay = i.raw.viewports.get(&egui::ViewportId(id));
        (
            i.viewport().inner_rect.map_or(egui::Pos2::ZERO, |r| r.min),
            i.viewport().native_pixels_per_point.unwrap_or(1.0),
            overlay.and_then(|info| info.native_pixels_per_point),
        )
    });
    // LINUX-CHECK: with two monitors, open a docked plugin's Size picker with its window on the
    // second one: the list must stand under its pill.
    let position = overlay_position(origin, anchor, wrapper_scale, overlay_scale);
    if overlay_scale.is_none() && !ctx.embed_viewports() {
        // The next frame knows the overlay's scale.
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
    let builder = egui::ViewportBuilder::default()
        .with_title("")
        .with_decorations(false)
        .with_resizable(false)
        .with_taskbar(false)
        .with_active(false)
        .with_window_level(egui::WindowLevel::AlwaysOnTop)
        .with_window_type(match kind {
            OverlayKind::Tooltip => egui::X11WindowType::Tooltip,
            OverlayKind::Dropdown => egui::X11WindowType::DropdownMenu,
        })
        .with_mouse_passthrough(kind == OverlayKind::Tooltip)
        .with_visible(!STARTS_HIDDEN || overlay_scale.is_some())
        .with_position(position)
        .with_inner_size(size);
    let mut add_contents = Some(add_contents);
    ctx.show_viewport_immediate(egui::ViewportId(id), builder, |ui, class| {
        let add = add_contents.take()?;
        let inner = |ui: &mut egui::Ui| {
            ui.set_width(content_size.x);
            add(ui)
        };
        Some(if class == egui::ViewportClass::EmbeddedWindow {
            egui::Area::new(id)
                .order(egui::Order::Tooltip)
                .fixed_pos(anchor)
                .show(&ui.ctx().clone(), |ui| frame.show(ui, inner).inner)
                .inner
        } else {
            egui::CentralPanel::default()
                .frame(frame)
                .show_inside(ui, inner)
                .inner
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overlay_is_used_only_with_a_docked_native_gui() {
        assert_eq!(BarLayer::for_wrapper(false, false), BarLayer::Plain);
        assert_eq!(BarLayer::for_wrapper(false, true), BarLayer::Plain);
        assert_eq!(
            BarLayer::for_wrapper(true, true),
            BarLayer::Overlay {
                plugin_focused: true
            }
        );
    }

    /// Pixels are the overlay's points times its own scale: they must be the anchor's.
    #[test]
    fn the_overlay_lands_on_its_anchor_whatever_the_two_monitors_scales() {
        let (origin, anchor) = (egui::pos2(-200.0, -600.0), egui::pos2(100.0, 30.0));
        for (wrapper, overlay, pixels) in [
            (1.0, None, egui::pos2(-100.0, -570.0)),
            (1.0, Some(1.5), egui::pos2(-100.0, -570.0)),
            (1.5, Some(1.5), egui::pos2(-150.0, -855.0)),
            (1.5, Some(1.0), egui::pos2(-150.0, -855.0)),
        ] {
            let points = overlay_position(origin, anchor, wrapper, overlay);
            let landed = points * overlay.unwrap_or(wrapper);
            assert!(landed.distance(pixels) < 0.01, "{wrapper} on {overlay:?}");
        }
    }

    /// One frame with a "Bar" button carrying a hover text on `layer`, the
    /// pointer at `pos`; the button's rect and id.
    fn hover_frame(
        ctx: &egui::Context,
        layer: BarLayer,
        time: f64,
        pos: egui::Pos2,
    ) -> (egui::Rect, egui::Id) {
        let input = egui::RawInput {
            time: Some(time),
            events: vec![egui::Event::PointerMoved(pos)],
            ..Default::default()
        };
        let mut out = (egui::Rect::NOTHING, egui::Id::NULL);
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let response = ui.button("Bar");
                out = (response.rect, response.id);
                hover_text(response, layer, "What it does.");
            });
        });
        out
    }

    fn overlay_visible(ctx: &egui::Context, id: egui::Id) -> bool {
        let layer = egui::LayerId::new(egui::Order::Tooltip, overlay_id(id));
        ctx.memory(|m| m.areas().is_visible(&layer))
    }

    /// Above a docked GUI the hover text shows in the overlay once the tooltip
    /// delay is over, and goes with the pointer; on the plain layer it is
    /// egui's own tooltip and no overlay.
    #[test]
    fn a_hover_text_shows_in_the_overlay_only_above_a_docked_gui() {
        let overlay = BarLayer::Overlay {
            plugin_focused: false,
        };
        let ctx = crate::fonts::context();
        let (button, id) = hover_frame(&ctx, overlay, 0.0, egui::Pos2::ZERO);
        hover_frame(&ctx, overlay, 0.1, button.center());
        assert!(!overlay_visible(&ctx, id), "not before the delay");
        hover_frame(&ctx, overlay, 2.0, button.center());
        assert!(overlay_visible(&ctx, id));
        hover_frame(&ctx, overlay, 2.1, egui::pos2(500.0, 500.0));
        assert!(!overlay_visible(&ctx, id), "gone with the pointer");

        let ctx = crate::fonts::context();
        let (button, id) = hover_frame(&ctx, BarLayer::Plain, 0.0, egui::Pos2::ZERO);
        for time in [0.1, 2.0] {
            hover_frame(&ctx, BarLayer::Plain, time, button.center());
        }
        assert!(!overlay_visible(&ctx, id));
    }
}
