//! The Quantize dialog of the Tools menu: Strength, Starts, Ends and Keep length, applied to the
//! acting notes as one undo step and saved per user. The open dialog and the saved settings live
//! in the egui context (one piano roll window at a time), so the key handler, the menu and the
//! panel read the same values.

use super::tools_menu::Tool;
use crate::grid_assist::QuantizeSettings;
use crate::midi_clip::MidiClip;
use crate::time_signature::TimeSignature;
use eframe::egui;

/// The dialog while it is open: the settings being edited and the pass that opened it (a click
/// that opened it must not also close it as a click outside).
#[derive(Clone, Copy)]
struct Open {
    draft: QuantizeSettings,
    since_pass: u64,
}

fn dialog_id() -> egui::Id {
    egui::Id::new("piano_roll_quantize_dialog")
}

/// What "Quantize now" applies: the last settings applied here, else the saved ones.
pub(super) fn saved(ctx: &egui::Context) -> QuantizeSettings {
    let id = dialog_id().with("saved");
    if let Some(settings) = ctx.data(|d| d.get_temp::<QuantizeSettings>(id)) {
        return settings;
    }
    let settings = crate::settings::load_quantize();
    ctx.data_mut(|d| d.insert_temp(id, settings));
    settings
}

/// An open dialog takes the keys: the grid's shortcuts and the computer keyboard stand down.
pub(super) fn is_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<Open>(dialog_id())).is_some()
}

pub(super) fn open(ctx: &egui::Context) {
    let open = Open {
        draft: saved(ctx),
        since_pass: ctx.cumulative_pass_nr(),
    };
    ctx.data_mut(|d| d.insert_temp(dialog_id(), open));
}

fn close(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<Open>(dialog_id()));
    #[cfg(test)]
    for key in ["Apply", "Cancel", "Starts", "Ends", "Keep length"] {
        super::performance_pane::GEOMETRY.forget(ctx, &format!("quantize_{key}"));
    }
}

/// Draws the dialog while it is open. Apply or Enter runs Quantize with the draft and saves it;
/// Cancel, Escape and a click outside change nothing.
pub(super) fn show(ctx: &egui::Context, clip: &mut MidiClip, meter: TimeSignature) {
    let Some(Open {
        mut draft,
        since_pass,
    }) = ctx.data(|d| d.get_temp::<Open>(dialog_id()))
    else {
        return;
    };
    let runnable = draft.does_anything() && !clip.notes.is_empty();
    let (mut apply, mut cancel) = (false, false);
    let shown = crate::ui::widgets::modal_window(ctx, dialog_id(), "Quantize").show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.label("Strength")
                .on_hover_text("How far each note moves towards its grid line; below 100 % each press moves it closer");
            let mut percent = draft.strength * 100.0;
            crate::ui::flat_field(ui, |ui| {
                ui.add(
                    crate::ui::widgets::DragField::new(&mut percent)
                        .range(0.0..=100.0)
                        .fixed_decimals(0)
                        .suffix(" %"),
                )
            });
            draft.strength = (percent / 100.0).clamp(0.0, 1.0);
        });
        ui.horizontal(|ui| {
            let toggle = |ui: &mut egui::Ui, label: &str, on: &mut bool, hover: &str| {
                let pill = crate::ui::pill_toggle(ui, label, *on).on_hover_text(hover);
                #[cfg(test)]
                super::performance_pane::GEOMETRY.note(ui.ctx(), format!("quantize_{label}"), pill.rect);
                if pill.clicked() {
                    *on = !*on;
                }
            };
            toggle(ui, "Starts", &mut draft.starts, "Move the notes' starts to the Grid");
            toggle(ui, "Ends", &mut draft.ends, "Move the notes' ends to the Grid (the length changes, one grid step at least)");
            // With Ends on the end goes to the grid whatever the length was.
            let state = crate::ui::widgets::WidgetState::active_if(!draft.ends);
            crate::ui::widgets::widget_state_scope_why(
                ui,
                state,
                "With Ends on, the end goes to the Grid and the length changes anyway",
                |ui| {
                    toggle(
                        ui,
                        "Keep length",
                        &mut draft.keep_length,
                        "Starts only: on, a moved start carries its end along; off, the end stays and the length changes",
                    )
                },
            );
        });
        ui.horizontal(|ui| {
            let button = crate::ui::widgets::pill_button_enabled(ui, "Apply", runnable);
            #[cfg(test)]
            super::performance_pane::GEOMETRY.note(ui.ctx(), "quantize_Apply", button.rect);
            apply = if runnable {
                button.clicked()
            } else {
                button.on_disabled_hover_text(if draft.does_anything() {
                    "No notes in the clip"
                } else {
                    "Nothing to do: Starts and Ends are both off"
                });
                false
            };
            let cancel_pill = crate::ui::pill_button(ui, "Cancel");
            #[cfg(test)]
            super::performance_pane::GEOMETRY.note(ui.ctx(), "quantize_Cancel", cancel_pill.rect);
            cancel = cancel_pill.clicked();
        });
    });
    let (enter, escape, pressed_at) = ctx.input(|i| {
        (
            i.key_pressed(egui::Key::Enter),
            i.key_pressed(egui::Key::Escape),
            i.pointer
                .any_pressed()
                .then(|| i.pointer.interact_pos())
                .flatten(),
        )
    });
    let outside = pressed_at.is_some_and(|at| {
        ctx.cumulative_pass_nr() > since_pass
            && shown.is_some_and(|w| !w.response.rect.contains(at))
    });
    if escape || outside || cancel {
        close(ctx);
    } else if (apply || enter) && runnable {
        Tool::Quantize.apply(clip, meter, draft);
        ctx.data_mut(|d| d.insert_temp(dialog_id().with("saved"), draft));
        if let Err(e) = crate::settings::save_quantize(draft) {
            eprintln!("[settings] Quantize settings were not saved: {e}");
        }
        close(ctx);
    } else {
        ctx.data_mut(|d| d.insert_temp(dialog_id(), Open { draft, since_pass }));
    }
}
