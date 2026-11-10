//! Per-item double-click detection for list rows.
//!
//! egui's `Response::double_clicked` only checks that two clicks landed
//! within `max_double_click_delay` and `max_click_dist` of each other, so clicking
//! row A and then the row next to it quickly reads as a double-click on B. Every list
//! where a double-click acts on its item (Browser rows, the file pickers,
//! track names, effect slots, the automation-target tree) goes through
//! [`list_click`] instead, which only counts the second click when it hit
//! the same item as the first.
//!
//! [`rename_click`] is the scheme's rename gesture on a row (Browser rows,
//! track names, pads): a Shift+click or a double-click
//! (`controls::rename_click`).

/// What one frame's primary click on a list row means.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ListClick {
    None,
    Single,
    Double,
}

impl ListClick {
    pub(crate) fn is_double(self) -> bool {
        self == ListClick::Double
    }

    pub(crate) fn is_single(self) -> bool {
        self == ListClick::Single
    }
}

/// The last click on any tracked list item. One for the whole app: a
/// click on any other item, in any list, starts a fresh pair.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct ClickTracker {
    last: Option<(egui::Id, f64)>,
}

impl ClickTracker {
    /// Records a click on `item` at `now` (seconds). A second click on the
    /// same item within `max_delay` is a double-click, and ends the pair,
    /// so a third click counts as a fresh single click (as egui's own
    /// triple-click is not a double-click either).
    pub(crate) fn register(&mut self, item: egui::Id, now: f64, max_delay: f64) -> ListClick {
        match self.last {
            Some((prev, at)) if prev == item && now - at < max_delay => {
                self.last = None;
                ListClick::Double
            }
            _ => {
                self.last = Some((item, now));
                ListClick::Single
            }
        }
    }
}

/// Classifies `response`'s primary click on the list item `item`. `item`
/// must be unique across lists (salt it with the list's name), since the
/// tracker is shared. Call once per row per frame, in place of
/// `clicked()`/`double_clicked()`.
pub(crate) fn list_click(ui: &egui::Ui, item: egui::Id, response: &egui::Response) -> ListClick {
    if !response.clicked() {
        return ListClick::None;
    }
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let max_delay = ctx.options(|o| o.input_options.max_double_click_delay);
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<ClickTracker>(egui::Id::new("slimphonic_list_click"))
            .register(item, now, max_delay)
    })
}

impl ListClick {
    /// `response`'s own click, for an item outside a tracked list (a pad,
    /// a lane placement, a library heading): egui's pointer-global
    /// double-click, good enough where no neighbour shares the spot.
    pub(crate) fn of(response: &egui::Response) -> ListClick {
        if response.double_clicked() {
            ListClick::Double
        } else if response.clicked() {
            ListClick::Single
        } else {
            ListClick::None
        }
    }
}

/// Whether `click` on `response` is the scheme's rename gesture
/// (`controls::current().rename_click`): a Shift+click with no other
/// modifier, or a double-click. F2 and Ctrl+R rename in every scheme
/// (`widgets::inline_rename`), as does the item's menu.
pub(crate) fn rename_click(ui: &egui::Ui, click: ListClick, response: &egui::Response) -> bool {
    let _ = response;
    let shift_click = click.is_single() && shift_alone(ui);
    crate::controls::current().rename_click(shift_click, click.is_double())
}

/// `rename_click` for an item whose double-click has a job of its own (a
/// placement opens its editor, a sample row adds a track): only the click
/// form renames there, whatever the scheme.
pub(crate) fn rename_shift_click(ui: &egui::Ui, response: &egui::Response) -> bool {
    let shift_click = response.clicked() && shift_alone(ui);
    crate::controls::current().rename_click(shift_click, false)
}

fn shift_alone(ui: &egui::Ui) -> bool {
    ui.input(|i| i.modifiers.shift && !i.modifiers.command && !i.modifiers.alt)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELAY: f64 = 0.3;

    fn id(name: &str) -> egui::Id {
        egui::Id::new(name)
    }

    #[test]
    fn a_quick_click_on_another_item_is_a_single_click() {
        let mut t = ClickTracker::default();
        assert_eq!(t.register(id("A"), 1.0, DELAY), ListClick::Single);
        assert_eq!(t.register(id("B"), 1.1, DELAY), ListClick::Single);
        // B's click started its own pair.
        assert_eq!(t.register(id("B"), 1.2, DELAY), ListClick::Double);
    }

    #[test]
    fn two_quick_clicks_on_the_same_item_are_a_double_click() {
        let mut t = ClickTracker::default();
        assert_eq!(t.register(id("A"), 1.0, DELAY), ListClick::Single);
        assert_eq!(t.register(id("A"), 1.2, DELAY), ListClick::Double);
        // A third click starts over.
        assert_eq!(t.register(id("A"), 1.25, DELAY), ListClick::Single);
    }

    #[test]
    fn two_slow_clicks_on_the_same_item_are_two_single_clicks() {
        let mut t = ClickTracker::default();
        assert_eq!(t.register(id("A"), 1.0, DELAY), ListClick::Single);
        assert_eq!(t.register(id("A"), 1.5, DELAY), ListClick::Single);
    }

    #[test]
    fn a_to_b_back_to_a_quickly_is_no_double_click() {
        let mut t = ClickTracker::default();
        t.register(id("A"), 1.0, DELAY);
        t.register(id("B"), 1.1, DELAY);
        assert_eq!(t.register(id("A"), 1.2, DELAY), ListClick::Single);
    }

    /// Through the real egui plumbing: two clicks on two different rows
    /// in quick succession, where egui itself reports a double-click.
    #[test]
    fn list_click_ignores_egui_double_clicks_across_rows() {
        let ctx = crate::fonts::context();
        // Rows closer than egui's `max_click_dist`, which it also demands of a double-click.
        let rect_a = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 4.0));
        let rect_b = egui::Rect::from_min_size(egui::pos2(0.0, 4.0), egui::vec2(100.0, 4.0));
        let mut time = 0.0;
        // Each click is a hover frame (egui hit-tests against the previous
        // frame's widgets), then a press frame and a release frame at `pos`.
        let mut click = |pos: egui::Pos2| -> (ListClick, ListClick, bool) {
            let mut out = (ListClick::None, ListClick::None, false);
            for button in [None, Some(true), Some(false)] {
                time += 0.02;
                let mut events = vec![egui::Event::PointerMoved(pos)];
                if let Some(pressed) = button {
                    events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let input = egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(200.0, 200.0),
                    )),
                    events,
                    ..Default::default()
                };
                let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                    egui::CentralPanel::default().show_inside(ui, |ui| {
                        let a = ui.interact(rect_a, id("row A"), egui::Sense::click());
                        let b = ui.interact(rect_b, id("row B"), egui::Sense::click());
                        let (ca, cb) = (list_click(ui, id("A"), &a), list_click(ui, id("B"), &b));
                        if button == Some(false) {
                            out = (ca, cb, b.double_clicked());
                        }
                    });
                });
            }
            out
        };
        assert_eq!(click(rect_a.center()).0, ListClick::Single);
        let (_, on_b, egui_says_double) = click(rect_b.center());
        assert!(egui_says_double, "egui's own check is pointer-global");
        assert_eq!(on_b, ListClick::Single);
        assert_eq!(click(rect_b.center()).1, ListClick::Double);
    }

    /// Clicks a row with `modifiers` (press and release on separate
    /// frames, twice for a double-click) and reports whether any frame was
    /// the rename click under the default scheme (Shift+click).
    fn click_renames(modifiers: egui::Modifiers, twice: bool) -> bool {
        let ctx = crate::fonts::context();
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 20.0));
        let pos = rect.center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        };
        let mut frames = vec![
            vec![egui::Event::PointerMoved(pos)],
            vec![button(true)],
            vec![button(false)],
        ];
        if twice {
            frames.push(vec![button(true)]);
            frames.push(vec![button(false)]);
        }
        frames.push(Vec::new());
        let mut renamed = false;
        for (n, events) in frames.into_iter().enumerate() {
            let input = egui::RawInput {
                time: Some(n as f64 * 0.05),
                modifiers,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                events,
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let row = ui.interact(rect, id("row"), egui::Sense::click_and_drag());
                    let click = list_click(ui, id("row"), &row);
                    renamed |= rename_click(ui, click, &row);
                });
            });
        }
        renamed
    }

    #[test]
    fn a_shift_click_is_the_rename_click_and_other_clicks_are_not() {
        assert!(click_renames(egui::Modifiers::SHIFT, false));
        assert!(!click_renames(egui::Modifiers::NONE, false));
        assert!(!click_renames(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            false
        ));
        // A plain double-click renames only where the scheme says so.
        assert!(!click_renames(egui::Modifiers::NONE, true));
    }
}
