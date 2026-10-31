use super::*;

/// Every `Order::Tooltip` layer currently open, after letting real
/// tooltip timing (`Style::interaction.tooltip_delay`, 0.5s by
/// default) actually elapse -- driven with an explicit, advancing
/// `RawInput::time` rather than a real sleep, so this stays fast and
/// deterministic. A first frame lays the widget out (rect not yet
/// known before that); a second frame moves the pointer onto it
/// (`time_since_last_movement` resets to 0, too soon to show
/// anything yet); a third, one second later with no further pointer
/// event, is where a real tooltip actually appears.
/// A fixed-size, narrow child `Ui` (`ui.set_max_width` alone doesn't
/// actually constrain a fresh `CentralPanel`'s own wrap width here —
/// confirmed empirically, not assumed: it kept laying the label out
/// at ~300px) so `.truncate()` is guaranteed to actually elide the
/// long test string.
fn add_in_30px_child(
    ui: &mut egui::Ui,
    add_widget: &impl Fn(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
        egui::pos2(0.0, 0.0),
        egui::vec2(30.0, 20.0),
    )));
    add_widget(&mut child)
}

fn open_tooltip_layer_count(add_widget: impl Fn(&mut egui::Ui) -> egui::Response) -> usize {
    let ctx = crate::fonts::context();
    let mut rect = egui::Rect::NOTHING;
    let _ = ctx.run(
        egui::RawInput {
            time: Some(0.0),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rect = add_in_30px_child(ui, &add_widget).rect;
            });
        },
    );
    let _ = ctx.run(
        egui::RawInput {
            time: Some(0.0),
            events: vec![egui::Event::PointerMoved(rect.center())],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                add_in_30px_child(ui, &add_widget);
            });
        },
    );
    let _ = ctx.run(
        egui::RawInput {
            time: Some(1.0),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                add_in_30px_child(ui, &add_widget);
            });
        },
    );
    ctx.memory(|m| {
        m.layer_ids()
            .filter(|l| l.order == egui::Order::Tooltip)
            .count()
    })
}

/// Regression test for a real, reported bug: hovering a Browser-pane
/// sample name showed two stacked tooltip boxes instead of one.
/// Root cause (confirmed by reading the vendored `egui::Label::ui`
/// source, not guessed): `egui::Label`'s own `Widget::ui` silently
/// adds its own `on_hover_text` whenever the layout actually elides
/// text, so a caller's *own* `.on_hover_text(...)` on a truncated
/// label stacks a second, separate tooltip `Area` under the first
/// rather than replacing it. This counts real egui tooltip layers:
/// `truncating_label` (used at every Samples/Instruments/Effects/
/// Clips row) opens exactly one when its text elides at a 30px width.
#[test]
fn truncating_label_shows_one_tooltip_when_its_text_elides() {
    let long_text = "a_genuinely_long_name_that_must_elide_at_30px.wav";

    let fixed_count = open_tooltip_layer_count(|ui| {
        truncating_label(ui, long_text, egui::Sense::click_and_drag())
            .on_hover_text("richer hover text")
    });
    assert_eq!(
        fixed_count, 1,
        "truncating_label must show exactly one tooltip, even when its \
         text actually elides"
    );
}

/// The control for the test above: a widget of our own that hangs two
/// tooltips on one response does count 2, so a count of 1 above means
/// something.
#[test]
fn the_tooltip_counter_sees_two_stacked_tooltips() {
    let stacked = open_tooltip_layer_count(|ui| {
        ui.label("short")
            .on_hover_text("first")
            .on_hover_text("second")
    });
    assert_eq!(stacked, 2, "two on_hover_text calls stack two tooltips");
}
