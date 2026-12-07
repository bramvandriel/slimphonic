//! The Controls dialog (`plans/20261019.ControlSchemes.md`, C5): the
//! "Controls" button beside "Audio" in the Top menu opens the preset row and
//! the six choices, in the user's order. Every pick goes through the
//! model's setters (`controls.rs`), which keep the rules (precision and copy
//! differ, Shift+click never both renames and toggles, Alt stays off the
//! press-time roles on a reserving desktop), then becomes the current scheme
//! and is saved; a dialog can never save a clash.

use crate::controls::{
    self, capitalized, Controls, Intention, Modifier, NoteDoubleClick, Preset, RenameGesture,
    RmbAction, ALT_MOUSE_RESERVED_HERE,
};
use crate::settings::StoredId;
use crate::texts;
use crate::ui::widgets::{
    button_pill, checkbox_ui, dialog_popup_with, pill_width_tight, popup_title, widget_state_scope,
    WidgetState,
};
use crate::SlimphonicApp;
use eframe::egui;

pub(crate) const CONTROLS_POPUP: &str = "controls_popup";

const ALT_WORKS_LABEL: &str = "Alt with the mouse works on this desktop";

/// Just under the widest rows, the modifier rows (label and three
/// "Double-click"-wide pills, about 552 in all), so no row wraps.
const DIALOG_WIDTH: f32 = 540.0;

impl SlimphonicApp {
    /// The "Controls" button and its dialog; a change is installed as the
    /// current scheme and saved at once.
    pub(crate) fn draw_controls_button(&mut self, ui: &mut egui::Ui) {
        let width = super::top_bar::top_menu_button_width(ui);
        let button = crate::ui::widgets::pill(
            ui,
            "Controls",
            Some(width),
            false,
            crate::theme::palette().daw_accent,
            true,
        )
        .on_hover_text(texts::text("controls.button"));
        if button.clicked() {
            self.dialogs.controls_popup_open = !self.dialogs.controls_popup_open;
        }
        let mut open = self.dialogs.controls_popup_open;
        let id = egui::Id::new(CONTROLS_POPUP);
        let mut failed = None;
        dialog_popup_with(ui, id, &mut open, &button, DIALOG_WIDTH, |ui| {
            // The plain theme, not the popup's menu look: pills and labels,
            // not menu entries.
            *ui.style_mut() = (*ui.ctx().global_style()).clone();
            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                ui.set_min_width(DIALOG_WIDTH);
                popup_title(ui, "Controls");
                let mut scheme = controls::current();
                if draw_controls_dialog(ui, &mut scheme) {
                    controls::set_current(scheme);
                    if let Err(e) = crate::settings::save_controls(&scheme) {
                        failed = Some(format!("Couldn't save the control scheme: {e}"));
                    }
                }
            });
        });
        self.dialogs.controls_popup_open = open;
        if failed.is_some() {
            self.status.set(crate::app_state::Severity::Error, failed);
        }
    }
}

/// The dialog's rows on `scheme`: the preset row, then the six choices.
/// Returns whether anything changed.
pub(crate) fn draw_controls_dialog(ui: &mut egui::Ui, scheme: &mut Controls) -> bool {
    let before = *scheme;
    ui.horizontal(|ui| {
        ui.label("Preset");
        let mut labels: Vec<&str> = Preset::NAMED.iter().map(|p| p.label()).collect();
        labels.push(Preset::Custom.label());
        let width = pill_width_tight(ui, &labels);
        let current = scheme.preset_of();
        for preset in Preset::NAMED {
            if button_pill(ui, preset.label(), current == preset, width)
                .on_hover_text(preset_hint(scheme, preset))
                .clicked()
            {
                *scheme = Controls::preset_with(preset, scheme.alt_mouse_ok());
            }
        }
        // Custom only shows: it is what any edited row makes.
        widget_state_scope(ui, WidgetState::Inactive, |ui| {
            button_pill(ui, Preset::Custom.label(), current == Preset::Custom, width)
                .on_hover_text(texts::text("controls.custom"));
        });
    });
    ui.add_space(6.0);

    let option_width = pill_width_tight(ui, &["Double-click"]);
    egui::Grid::new("controls_rows")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Delete clips, notes and automation quickly")
                .on_hover_text(texts::text("controls.right_click"));
            ui.horizontal(|ui| {
                let lit = match scheme.rmb() {
                    RmbAction::Delete => 0,
                    RmbAction::Menu => 1,
                };
                for (i, (label, action)) in
                    [("RMB", RmbAction::Delete), ("Shift+RMB", RmbAction::Menu)]
                        .into_iter()
                        .enumerate()
                {
                    if button_pill(ui, label, lit == i, option_width).clicked() {
                        scheme.set_rmb(action);
                    }
                }
            });
            ui.end_row();

            ui.label("Rename")
                .on_hover_text(texts::text("controls.rename"));
            ui.horizontal(|ui| {
                let shift_ok = scheme.rename_shift_click_available();
                widget_state_scope(ui, WidgetState::active_if(shift_ok), |ui| {
                    let pill = button_pill(
                        ui,
                        "Shift+click",
                        scheme.rename() == RenameGesture::ShiftClick,
                        option_width,
                    );
                    let pill = if shift_ok {
                        pill
                    } else {
                        pill.on_hover_text(texts::text("controls.rename_shift"))
                    };
                    if pill.clicked() {
                        scheme.set_rename(RenameGesture::ShiftClick);
                    }
                });
                if button_pill(
                    ui,
                    "Double-click",
                    scheme.rename() == RenameGesture::DoubleClick,
                    option_width,
                )
                .clicked()
                {
                    scheme.set_rename(RenameGesture::DoubleClick);
                }
            });
            ui.end_row();

            ui.label("Double-click a note")
                .on_hover_text(texts::text("controls.double_click_note"));
            ui.horizontal(|ui| {
                for (label, action) in [
                    ("Delete", NoteDoubleClick::Delete),
                    ("Nothing", NoteDoubleClick::Nothing),
                ] {
                    if button_pill(
                        ui,
                        label,
                        scheme.note_double_click() == action,
                        option_width,
                    )
                    .clicked()
                    {
                        scheme.set_note_double_click(action);
                    }
                }
            });
            ui.end_row();

            modifier_row(
                ui,
                scheme,
                "Drag-to-copy modifier",
                texts::text("controls.copy"),
                option_width,
                |s| s.copy(),
                |s, m| s.set_copy(m),
            );
            modifier_row(
                ui,
                scheme,
                "Selection modifier (add or remove one item)",
                texts::text("controls.selection_modifier"),
                option_width,
                |s| s.select(),
                |s, m| s.set_select(m),
            );
            modifier_row(
                ui,
                scheme,
                "Precision modifier (bypass snap, fine knobs)",
                texts::text("controls.precision"),
                option_width,
                |s| s.precision(),
                |s, m| s.set_precision(m),
            );
            modifier_row(
                ui,
                scheme,
                PAINT_FOLLOW_LABEL,
                texts::text("controls.paint_follow"),
                option_width,
                |s| s.paint_follow(),
                |s, m| s.set_paint_follow(m),
            );
            modifier_row(
                ui,
                scheme,
                PAINT_LONG_LABEL,
                texts::text("controls.paint_long"),
                option_width,
                |s| s.paint_long(),
                |s, m| s.set_paint_long(m),
            );
            modifier_row(
                ui,
                scheme,
                CUT_REPEAT_LABEL,
                texts::text("controls.cut_repeat"),
                option_width,
                |s| s.cut_repeat(),
                |s, m| s.set_cut_repeat(m),
            );
        });

    if ALT_MOUSE_RESERVED_HERE {
        let mut ok = scheme.alt_mouse_ok();
        if checkbox_ui(ui, &mut ok, ALT_WORKS_LABEL)
            .on_hover_text(texts::text("controls.alt_works"))
            .changed()
        {
            scheme.set_alt_mouse_ok(ok);
        }
    }
    ui.add_space(4.0);
    ui.weak(format!("Velocity / pan drag: {}", scheme.value_keys()))
        .on_hover_text(texts::text("controls.value_drag"));
    ui.weak(format!("Velocity wheel: {}", scheme.velocity_wheel_key()))
        .on_hover_text(texts::text("controls.velocity_wheel"));
    ui.weak(format!(
        "{} does the other right-click action. {} erases what it crosses.",
        capitalized(&scheme.describe(Intention::ItemMenu)),
        capitalized(&scheme.describe(Intention::Eraser)),
    ));
    *scheme != before
}

/// The paint-follow row's label.
const PAINT_FOLLOW_LABEL: &str = "Paint follow modifier (piano roll)";

/// The paint-long row's label.
const PAINT_LONG_LABEL: &str = "Paint one long note (piano roll)";

/// The cut-repeat row's label.
const CUT_REPEAT_LABEL: &str = "Cut repeat modifier (piano roll)";

/// One modifier row: the label, then a Shift / Ctrl / Alt pill; a pill the
/// scheme cannot offer (Alt on a reserving desktop)
/// is inactive with the reason on hover.
#[allow(clippy::too_many_arguments)]
fn modifier_row(
    ui: &mut egui::Ui,
    scheme: &mut Controls,
    label: &str,
    hint: &str,
    width: f32,
    current: impl Fn(&Controls) -> Modifier,
    set: impl Fn(&mut Controls, Modifier),
) {
    ui.label(label).on_hover_text(hint);
    ui.horizontal(|ui| {
        for &m in Modifier::ALL {
            let available = scheme.press_modifier_available(m);
            let lit = current(scheme) == m;
            let rect = widget_state_scope(ui, WidgetState::active_if(available), |ui| {
                let pill = button_pill(ui, m.label(), lit, width);
                if pill.clicked() {
                    set(scheme, m);
                }
                pill.rect
            });
            if !available {
                // The inactive cover swallows the pill's own hover, so the
                // reason hangs on a hover-only widget above it.
                ui.interact(rect, ui.id().with((label, m.label())), egui::Sense::hover())
                    .on_hover_text(texts::text("controls.alt_reserved"));
            }
        }
    });
    ui.end_row();
}

/// The preset's description, plus what stands in for its Alt on this desktop.
fn preset_hint(scheme: &Controls, preset: Preset) -> String {
    let description = preset_description(preset);
    match scheme.alt_replacement(preset) {
        Some(m) => texts::fill(
            "controls.preset_alt_replaced",
            &[
                ("description", &description),
                ("key", &m.label()),
                ("alt_works", &ALT_WORKS_LABEL),
            ],
        ),
        None => description.to_string(),
    }
}

fn preset_description(preset: Preset) -> &'static str {
    match preset {
        Preset::Slimphonic | Preset::Custom => texts::text("controls.preset.slimphonic"),
        Preset::Ableton => texts::text("controls.preset.ableton"),
        Preset::FlStudio => texts::text("controls.preset.fl_studio"),
        Preset::Bitwig => texts::text("controls.preset.bitwig"),
        Preset::Cubase => texts::text("controls.preset.cubase"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widgets::{pill_width_for, text_width};

    /// Every text one frame painted, with its top-left.
    fn texts(output: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(t) => out.push((t.galley.text().to_string(), t.pos)),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// Draws the dialog on `scheme` with `events`; returns the painted texts.
    fn frame(
        ctx: &egui::Context,
        scheme: &mut Controls,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Pos2)> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 400.0),
            )),
            events,
            ..Default::default()
        };
        let output = crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_controls_dialog(ui, scheme);
            });
        });
        texts(&output)
    }

    /// Clicks the pill whose label is `text` (press and release on separate frames).
    fn click_text(ctx: &egui::Context, scheme: &mut Controls, text: &str) {
        // The first frame of a fresh context lays the preset row out narrower.
        frame(ctx, scheme, Vec::new());
        let drawn = frame(ctx, scheme, Vec::new());
        let (_, pos) = drawn
            .iter()
            .find(|(t, _)| t == text)
            .unwrap_or_else(|| panic!("{text:?} drawn, got {drawn:?}"));
        let pos = *pos + egui::vec2(4.0, 4.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(ctx, scheme, vec![egui::Event::PointerMoved(pos)]);
        frame(ctx, scheme, Vec::new());
        frame(ctx, scheme, vec![button(true)]);
        frame(ctx, scheme, vec![button(false)]);
        frame(ctx, scheme, Vec::new());
    }

    #[test]
    fn the_rows_and_presets_are_drawn_in_the_agreed_order() {
        let ctx = crate::fonts::context();
        let mut scheme = Controls::default();
        let drawn = frame(&ctx, &mut scheme, Vec::new());
        let labels = [
            "Delete clips, notes and automation quickly",
            "Rename",
            "Drag-to-copy modifier",
            "Selection modifier (add or remove one item)",
            "Precision modifier (bypass snap, fine knobs)",
            PAINT_FOLLOW_LABEL,
            PAINT_LONG_LABEL,
            CUT_REPEAT_LABEL,
        ];
        let ys: Vec<f32> = labels
            .iter()
            .map(|l| {
                drawn
                    .iter()
                    .find(|(t, _)| t == l)
                    .unwrap_or_else(|| panic!("{l:?} drawn"))
                    .1
                    .y
            })
            .collect();
        assert!(ys.windows(2).all(|w| w[0] < w[1]), "top to bottom: {ys:?}");
        for preset in Preset::NAMED {
            assert!(drawn.iter().any(|(t, _)| t == preset.label()), "{preset:?}");
        }
        assert!(drawn.iter().any(|(t, _)| t == "Custom"));
    }

    #[test]
    fn picking_pills_goes_through_the_setters_and_a_preset_sets_every_row() {
        let ctx = crate::fonts::context();
        let mut scheme = Controls::default();
        click_text(&ctx, &mut scheme, "Shift+RMB");
        assert_eq!(scheme.rmb(), RmbAction::Menu);
        click_text(&ctx, &mut scheme, "Double-click");
        assert_eq!(scheme.rename(), RenameGesture::DoubleClick);
        // Those two hand edits happen to spell Bitwig's scheme: the preset row says so.
        assert_eq!(scheme.preset_of(), Preset::Bitwig);
        click_text(&ctx, &mut scheme, "Ctrl");
        assert_eq!(
            scheme.copy(),
            Modifier::Ctrl,
            "the first Ctrl pill is the copy row's"
        );
        click_text(&ctx, &mut scheme, "FL Studio");
        assert_eq!(scheme.preset_of(), Preset::FlStudio);
        assert_eq!(scheme.rmb(), RmbAction::Delete);
        assert_eq!(scheme.copy(), Modifier::Shift);
    }

    #[test]
    fn clicking_each_preset_lights_that_preset_with_alt_reserved() {
        let ctx = crate::fonts::context();
        for preset in Preset::NAMED {
            let mut scheme = Controls::preset_with(Preset::Custom, false);
            click_text(&ctx, &mut scheme, preset.label());
            assert_eq!(scheme.preset_of(), preset, "{preset:?}");
            assert_eq!(scheme, Controls::preset(preset), "{preset:?} applied");
        }
    }

    #[test]
    fn clicking_ableton_keeps_ableton_although_it_repairs_to_bitwigs_scheme() {
        let ctx = crate::fonts::context();
        let mut scheme = Controls::default();
        click_text(&ctx, &mut scheme, "Ableton");
        assert_eq!(scheme.preset_of(), Preset::Ableton);
        if ALT_MOUSE_RESERVED_HERE {
            assert_eq!(scheme.precision(), Modifier::Shift, "Alt was replaced");
        }
    }

    #[test]
    fn a_hand_edit_after_a_preset_lights_custom() {
        let ctx = crate::fonts::context();
        let mut scheme = Controls::default();
        click_text(&ctx, &mut scheme, "Ableton");
        click_text(&ctx, &mut scheme, "RMB");
        assert_eq!(scheme.preset_of(), Preset::Custom);
    }

    #[test]
    fn a_preset_whose_alt_was_replaced_says_what_replaced_it() {
        let reserved = Controls::preset(Preset::Ableton);
        let hint = preset_hint(&reserved, Preset::Ableton);
        assert_eq!(
            hint.contains("becomes Shift"),
            ALT_MOUSE_RESERVED_HERE,
            "{hint}"
        );
        assert!(!preset_hint(&reserved, Preset::Bitwig).contains("becomes"));
        let ok = Controls::preset_with(Preset::Ableton, true);
        assert!(!preset_hint(&ok, Preset::Ableton).contains("becomes"));
    }

    /// With Shift as the selection modifier the Shift+click rename pill is
    /// inactive: a click on it changes nothing.
    #[test]
    fn shift_click_rename_is_inactive_while_shift_selects() {
        let ctx = crate::fonts::context();
        let mut scheme = Controls::default();
        // The six Shift pills: copy, select, precision, paint follow, paint long, cut repeat; the select
        // row is the second modifier row.
        let shifts: Vec<egui::Pos2> = frame(&ctx, &mut scheme, Vec::new())
            .into_iter()
            .filter(|(t, _)| t == "Shift")
            .map(|(_, p)| p)
            .collect();
        assert_eq!(shifts.len(), 6, "one Shift pill per modifier row");
        let pos = shifts[1] + egui::vec2(4.0, 4.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, &mut scheme, vec![egui::Event::PointerMoved(pos)]);
        frame(&ctx, &mut scheme, vec![button(true)]);
        frame(&ctx, &mut scheme, vec![button(false)]);
        assert_eq!(scheme.select(), Modifier::Shift);
        assert_eq!(
            scheme.rename(),
            RenameGesture::DoubleClick,
            "rename gave way"
        );
        click_text(&ctx, &mut scheme, "Shift+click");
        assert_eq!(
            scheme.rename(),
            RenameGesture::DoubleClick,
            "the pill is inert"
        );
    }

    /// The paint-follow row lists Shift, Ctrl and Alt, Shift lit, and a click on its Ctrl goes
    /// through the setter.
    #[test]
    fn the_paint_follow_row_is_listed_and_its_pills_set_the_modifier() {
        let ctx = crate::fonts::context();
        let mut scheme = Controls::default();
        let drawn = frame(&ctx, &mut scheme, Vec::new());
        let row_y = drawn
            .iter()
            .find(|(t, _)| t == PAINT_FOLLOW_LABEL)
            .expect("the row is drawn")
            .1
            .y;
        let ctrl = drawn
            .iter()
            .filter(|(t, _)| t == "Ctrl")
            .map(|(_, p)| *p)
            .find(|p| (p.y - row_y).abs() < 8.0)
            .expect("a Ctrl pill on the row");
        let pos = ctrl + egui::vec2(4.0, 4.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, &mut scheme, vec![egui::Event::PointerMoved(pos)]);
        frame(&ctx, &mut scheme, vec![button(true)]);
        frame(&ctx, &mut scheme, vec![button(false)]);
        assert_eq!(scheme.paint_follow(), Modifier::Ctrl);
        assert_eq!(scheme.copy(), Modifier::Ctrl, "no other row moved");
    }

    /// The cut-repeat row lists Shift, Ctrl and Alt, and a click on its Shift (the precision
    /// key) goes through the setter, which swaps the two.
    #[test]
    fn the_cut_repeat_row_is_listed_and_its_pills_set_the_modifier() {
        let ctx = crate::fonts::context();
        let mut scheme = Controls::default();
        let old = scheme.cut_repeat();
        let drawn = frame(&ctx, &mut scheme, Vec::new());
        let row_y = drawn
            .iter()
            .find(|(t, _)| t == CUT_REPEAT_LABEL)
            .expect("the row is drawn")
            .1
            .y;
        let on_row = |label: &str| {
            drawn
                .iter()
                .filter(|(t, _)| t == label)
                .map(|(_, p)| *p)
                .find(|p| (p.y - row_y).abs() < 8.0)
        };
        assert!(on_row("Ctrl").is_some() && on_row("Alt").is_some());
        let pos = on_row("Shift").expect("a Shift pill on the row") + egui::vec2(4.0, 4.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, &mut scheme, vec![egui::Event::PointerMoved(pos)]);
        frame(&ctx, &mut scheme, vec![button(true)]);
        frame(&ctx, &mut scheme, vec![button(false)]);
        assert_eq!(scheme.cut_repeat(), Modifier::Shift);
        assert_eq!(scheme.precision(), old, "precision took the old key");
    }

    /// The Top menu's Controls button opens the dialog, sized for its rows.
    #[test]
    fn the_controls_dialog_opens_from_the_top_menu() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.dialogs.controls_popup_open = true;
        for _ in 0..3 {
            let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                app.draw_top_bar(ui)
            });
        }
        let rect = ctx
            .memory(|m| m.area_rect(egui::Id::new(CONTROLS_POPUP)))
            .expect("the dialog drew");
        assert!(
            (DIALOG_WIDTH..DIALOG_WIDTH + 340.0).contains(&rect.width()),
            "fits its rows, not the window: {rect:?}"
        );
    }

    /// The tight pills are narrower than the generous ones, and the longest
    /// label of the rows still fits.
    #[test]
    fn the_tight_pills_are_narrower_than_the_generous_ones() {
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let labels = ["Shift+click", "Double-click", "Shift+RMB"];
                let old = pill_width_for(ui, &labels);
                let tight = pill_width_tight(ui, &["Double-click"]);
                assert!(tight < old, "{tight} < {old}");
                for l in labels {
                    assert!(text_width(ui, l, egui::TextStyle::Button) <= tight, "{l}");
                }
            });
        });
    }

    /// Where the desktop reserves Alt all six Alt pills are inert and say
    /// why; ticking the checkbox makes them active.
    #[test]
    fn every_alt_pill_is_inactive_while_alt_is_reserved() {
        if !ALT_MOUSE_RESERVED_HERE {
            return;
        }
        let ctx = crate::fonts::context();
        let mut scheme = Controls::default();
        let alts = |ctx: &egui::Context, scheme: &mut Controls| -> Vec<egui::Pos2> {
            frame(ctx, scheme, Vec::new())
                .into_iter()
                .filter(|(t, _)| t == "Alt")
                .map(|(_, p)| p)
                .collect()
        };
        let positions = alts(&ctx, &mut scheme);
        assert_eq!(positions.len(), 6);
        for alt in positions.iter() {
            let pos = *alt + egui::vec2(4.0, 4.0);
            // One move, then rest: a move every frame never lets the hover delay pass, and the
            // frames' clock is too slow for the delay itself.
            ctx.global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
            let mut drawn = frame(&ctx, &mut scheme, vec![egui::Event::PointerMoved(pos)]);
            for _ in 0..5 {
                drawn = frame(&ctx, &mut scheme, Vec::new());
            }
            assert!(
                drawn
                    .iter()
                    .any(|(t, _)| t == texts::text("controls.alt_reserved")),
                "{alt:?} {drawn:?}"
            );
        }
        let before = scheme;
        for alt in &positions {
            let pos = *alt + egui::vec2(4.0, 4.0);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(&ctx, &mut scheme, vec![egui::Event::PointerMoved(pos)]);
            frame(&ctx, &mut scheme, vec![button(true)]);
            frame(&ctx, &mut scheme, vec![button(false)]);
        }
        assert_eq!(scheme, before, "the pills are inert");
        scheme.set_alt_mouse_ok(true);
        for (row, alt) in positions.iter().enumerate() {
            let pos = *alt + egui::vec2(4.0, 4.0);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(&ctx, &mut scheme, vec![egui::Event::PointerMoved(pos)]);
            frame(&ctx, &mut scheme, vec![button(true)]);
            frame(&ctx, &mut scheme, vec![button(false)]);
            let got = [
                scheme.copy(),
                scheme.select(),
                scheme.precision(),
                scheme.paint_follow(),
                scheme.paint_long(),
                scheme.cut_repeat(),
            ][row];
            assert_eq!(got, Modifier::Alt, "row {row} active once ticked");
        }
    }
}
