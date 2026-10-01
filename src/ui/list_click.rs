//! Per-item double-click detection for list rows.
//!
//! egui's `Response::double_clicked` only checks that two clicks landed
//! within `max_double_click_delay` of each other *anywhere*, so clicking
//! row A and then row B quickly reads as a double-click on B. Every list
//! where a double-click acts on its item (Browser rows, the file pickers,
//! track names, effect slots, the automation-target tree) goes through
//! [`list_click`] instead, which only counts the second click when it hit
//! the same item as the first.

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
        let ctx = egui::Context::default();
        let rect_a = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 20.0));
        let rect_b = egui::Rect::from_min_size(egui::pos2(0.0, 20.0), egui::vec2(100.0, 20.0));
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
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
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
}
