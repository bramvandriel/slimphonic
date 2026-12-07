//! The Tools menu in toolbar row 2 and the one place a note command runs: the key handler and
//! the menu both go through `Tool::apply`, and both read the keys from `Tool::chords`.
//! Quantize, Glue and Legato change time and length only, so with nothing selected they act on
//! every note of the clip, a locked off-scale note of the Scale tab included.

use super::edit_ops::{chop_notes, duplicate_notes, glue_notes, legato_notes, quantize_notes};
use super::push_undo;
use crate::grid_assist::QuantizeSettings;
use crate::midi_clip::{MidiClip, MidiNote};
use crate::span_edit::SnapGrid;
use crate::texts;
use crate::time_signature::TimeSignature;
use eframe::egui;
use std::collections::HashSet;

/// The modifier of a command's key.
#[derive(Clone, Copy)]
enum Held {
    Ctrl,
    Alt,
}

/// A note command of the Tools menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Tool {
    Quantize,
    Glue,
    Legato,
    Chop,
    Duplicate,
}

impl Tool {
    pub(super) const ALL: [Tool; 5] = [
        Tool::Quantize,
        Tool::Glue,
        Tool::Legato,
        Tool::Chop,
        Tool::Duplicate,
    ];

    fn name(self) -> &'static str {
        match self {
            Tool::Quantize => "Quantize now",
            Tool::Glue => "Glue",
            Tool::Legato => "Legato",
            Tool::Chop => "Chop",
            Tool::Duplicate => "Duplicate",
        }
    }

    /// Every key that runs the command: the one table the handler, the menu and the F1 list's
    /// test read.
    fn chords(self) -> &'static [(Held, egui::Key)] {
        match self {
            Tool::Quantize => &[(Held::Alt, egui::Key::Q), (Held::Ctrl, egui::Key::U)],
            Tool::Glue => &[(Held::Ctrl, egui::Key::G)],
            Tool::Legato => &[(Held::Ctrl, egui::Key::L)],
            Tool::Chop => &[(Held::Alt, egui::Key::U)],
            Tool::Duplicate => &[(Held::Ctrl, egui::Key::D)],
        }
    }

    /// The keys as the menu shows them: "Alt+Q · Ctrl+U".
    pub(super) fn keys_text(self) -> String {
        let chords: Vec<String> = self
            .chords()
            .iter()
            .map(|(held, key)| {
                let held = match held {
                    Held::Ctrl => "Ctrl",
                    Held::Alt => "Alt",
                };
                format!("{held}+{}", key.name())
            })
            .collect();
        chords.join(" · ")
    }

    /// What the command does when it is inactive, and why.
    fn needs(self) -> &'static str {
        texts::text(match self {
            Tool::Quantize => "piano_roll.tools_menu.needs_notes",
            Tool::Glue | Tool::Legato => "piano_roll.tools_menu.needs_two",
            Tool::Chop | Tool::Duplicate => "piano_roll.tools_menu.needs_selection",
        })
    }

    pub(super) fn pressed(self, input: &egui::InputState) -> bool {
        self.chords().iter().any(|&(held, key)| {
            input.key_pressed(key)
                && match held {
                    Held::Ctrl => input.modifiers.command,
                    Held::Alt => input.modifiers.alt,
                }
        })
    }

    /// The notes the command acts on: the selection, and for the commands that change time
    /// only, every note of the clip when nothing is selected (locked notes included).
    fn acting_on(self, notes: &[MidiNote], selected: &HashSet<u64>) -> HashSet<u64> {
        let whole_clip =
            selected.is_empty() && matches!(self, Tool::Quantize | Tool::Glue | Tool::Legato);
        if whole_clip {
            // reads every note: quantize / glue / legato change time only, on both tabs
            notes.iter().map(|n| n.id).collect()
        } else {
            selected.clone()
        }
    }

    fn runs_on(self, acting: &HashSet<u64>) -> bool {
        match self {
            Tool::Glue | Tool::Legato => acting.len() >= 2,
            Tool::Quantize | Tool::Chop | Tool::Duplicate => !acting.is_empty(),
        }
    }

    /// Whether the command would change anything now.
    fn active(self, notes: &[MidiNote], selected: &HashSet<u64>) -> bool {
        self.runs_on(&self.acting_on(notes, selected))
    }

    /// Runs the command as one undo step; nothing happens (no undo step) when it is inactive or
    /// changes no note. `quantize` is what Quantize moves.
    pub(super) fn apply(
        self,
        clip: &mut MidiClip,
        meter: TimeSignature,
        quantize: QuantizeSettings,
    ) {
        let mut acting = self.acting_on(&clip.notes, &clip.selected_notes);
        if !self.runs_on(&acting) {
            return;
        }
        let MidiClip {
            notes,
            selected_notes,
            history,
            grid_division,
            next_note_id,
            ..
        } = clip;
        // Glue and Chop reorder notes: a change is a different set, not a different order.
        let sorted = |notes: &[MidiNote]| {
            let mut v = notes.to_vec();
            v.sort_by_key(|n| n.id);
            v
        };
        let before = notes.to_vec();
        let before_sorted = sorted(&before);
        match self {
            Tool::Quantize => {
                let grid = SnapGrid::new(*grid_division, meter);
                quantize_notes(notes, &mut acting, grid, quantize)
            }
            Tool::Glue => glue_notes(notes, &mut acting),
            Tool::Legato => legato_notes(notes, &acting),
            Tool::Chop => chop_notes(notes, &mut acting, *grid_division, next_note_id),
            Tool::Duplicate => duplicate_notes(notes, &mut acting, next_note_id, meter.bar_beats()),
        }
        if sorted(notes) == before_sorted {
            return;
        }
        push_undo(&before, selected_notes, history);
        // A command on a selection leaves the result selected; on the whole clip, nothing.
        if !selected_notes.is_empty() {
            *selected_notes = acting;
        }
    }
}

/// The key that ran a command this frame, if any.
pub(super) fn pressed_tool(ui: &egui::Ui) -> Option<Tool> {
    ui.input(|i| Tool::ALL.into_iter().find(|t| t.pressed(i)))
}

/// The Tools pill and its menu; the command picked this frame.
pub(super) fn draw_tools_menu(
    ui: &mut egui::Ui,
    notes: &[MidiNote],
    selected: &HashSet<u64>,
) -> Option<Tool> {
    let quantize = super::quantize_dialog::saved(ui.ctx());
    let button = crate::ui::widgets::pill_button(ui, "Tools");
    #[cfg(test)]
    super::performance_pane::GEOMETRY.note(ui.ctx(), "tools", button.rect);
    let id = ui.make_persistent_id("piano_roll_tools_menu");
    if button.clicked() {
        egui::Popup::toggle_id(ui.ctx(), id);
    }
    let button = button.on_hover_text(texts::text("piano_roll.tools"));
    crate::ui::widgets::popup_below(id, &button, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        crate::ui::widgets::apply_menu_style(ui.style_mut());
        ui.set_min_width(220.0);
        let mut picked = None;
        for tool in Tool::ALL {
            // not a pill: menu entry
            let entry = egui::Button::new(tool.name()).shortcut_text(tool.keys_text());
            let active = tool.active(notes, selected);
            let response = ui.add_enabled(active, entry);
            #[cfg(test)]
            super::performance_pane::GEOMETRY.note(
                ui.ctx(),
                format!("tool_{tool:?}"),
                response.rect,
            );
            let response = if !active {
                response.on_disabled_hover_text(tool.needs())
            } else if tool == Tool::Quantize {
                let settings = quantize.summary();
                response.on_hover_text(texts::fill(
                    "piano_roll.tools_menu.quantize_now",
                    &[("settings", &settings)],
                ))
            } else {
                response
            };
            if response.clicked() {
                picked = Some(tool);
            }
            if tool == Tool::Quantize {
                // not a pill: menu entry
                let more = ui.add(egui::Button::new("Quantize…"));
                #[cfg(test)]
                super::performance_pane::GEOMETRY.note(
                    ui.ctx(),
                    "quantize_dialog_entry",
                    more.rect,
                );
                if more
                    .on_hover_text(texts::text("piano_roll.tools_menu.quantize_settings"))
                    .clicked()
                {
                    super::quantize_dialog::open(ui.ctx());
                }
            }
        }
        picked
    })
    .flatten()
}
