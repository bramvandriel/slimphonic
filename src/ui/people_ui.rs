//! The People pill in the Top menu and its list: everyone who has the song open or still holds a
//! piece, each with the pieces they hold. The view is built only while the list is open.

use super::widgets::{paint_name_tag, pill_button, pill_button_enabled};
use crate::collab::locks::Tag;
use crate::project::pieces::PieceName;
use crate::{texts, SlimphonicApp};
use eframe::egui::{self, Align2};
use std::collections::{BTreeMap, HashSet};

#[cfg(test)]
mod tests;

const LIST_WIDTH: f32 = 320.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PeopleAction {
    TakeOver(PieceName),
    GiveBack(PieceName),
}

#[derive(Debug, PartialEq)]
pub(crate) struct PieceView {
    pub piece: PieceName,
    pub label: String,
    pub unsaved: bool,
    pub recording: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) struct PersonView {
    pub name: String,
    /// `None`: not in the song any more, still holding.
    pub hue: Option<u8>,
    pub mine: bool,
    pub pieces: Vec<PieceView>,
}

impl SlimphonicApp {
    /// Me first, then the others by name; each one's pieces in the song's order. Windows and
    /// computers of one collaborator id are one person.
    pub(crate) fn people_view(&self) -> Vec<PersonView> {
        let save = &self.save;
        let (presence, locks) = (&save.presence, &save.locks);
        let recording = self.recording_lanes();
        let person = |name: &str, hue, mine| PersonView {
            name: name.to_string(),
            hue,
            mine,
            pieces: Vec::new(),
        };
        let mut others: BTreeMap<u64, PersonView> = BTreeMap::new();
        for p in presence.people.iter().filter(|p| Some(p.id) != locks.me) {
            others
                .entry(p.id)
                .or_insert_with(|| person(&p.label, Some(p.hue), false));
        }
        let mut me = person(&presence.name, presence.hue, true);
        // A piece the session had and deleted is listed twice while its track is still there.
        let mut seen = HashSet::new();
        for piece in self.song_pieces().into_iter().filter(|p| seen.insert(*p)) {
            let piece_view = |unsaved, recording| PieceView {
                piece,
                label: self.piece_label(piece),
                unsaved,
                recording,
            };
            if locks.file.holds(&piece.file()) {
                let unsaved = locks.listed_since(piece, save.saved_at);
                me.pieces
                    .push(piece_view(unsaved, recording.contains(&piece.file())));
            } else if let Some(holding) = locks.others.get(&piece) {
                let who = others
                    .entry(holding.id)
                    .or_insert_with(|| person(&holding.label, None, false));
                who.pieces.push(piece_view(false, false));
            }
        }
        let mut others: Vec<_> = others.into_values().collect();
        others.sort_by(|a, b| a.name.cmp(&b.name));
        std::iter::once(me).chain(others).collect()
    }

    /// The pill, only while somebody else is in the song or holds something, and its list. A
    /// read-only window knows no holders: its pinned notice names who has the song open.
    pub(crate) fn draw_people_button(&self, ui: &mut egui::Ui) -> Option<PeopleAction> {
        let count = self.save.people_count();
        if count < 2 || self.save.read_only.is_some() {
            return None;
        }
        ui.separator();
        let button = pill_button(ui, &format!("People {count}"));
        let id = ui.make_persistent_id("people_popup");
        if button.clicked() {
            egui::Popup::toggle_id(ui.ctx(), id);
        }
        if !egui::Popup::is_id_open(ui.ctx(), id) {
            return None;
        }
        let view = self.people_view();
        let action = super::widgets::popup_below(
            id,
            &button,
            egui::PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                ui.set_width(LIST_WIDTH);
                // Twelve rows, then it scrolls.
                egui::ScrollArea::vertical()
                    .max_height(ui.spacing().interact_size.y * 12.0)
                    .show(ui, |ui| draw_people(ui, &view))
                    .inner
            },
        )
        .flatten();
        // The question opens over no list.
        if matches!(action, Some(PeopleAction::TakeOver(_))) {
            egui::Popup::close_id(ui.ctx(), id);
        }
        action
    }
}

fn draw_people(ui: &mut egui::Ui, view: &[PersonView]) -> Option<PeopleAction> {
    let mut action = None;
    for person in view {
        ui.horizontal(|ui| {
            let tag = Tag {
                name: &person.name,
                hue: person.hue,
                mine: person.mine,
            };
            // Painted first, then its rect claimed, so the tag has no hover of its own.
            let corner = ui.cursor().left_center();
            let rect = paint_name_tag(ui.painter(), corner, Align2::LEFT_CENTER, &tag, "");
            ui.allocate_rect(rect, egui::Sense::hover());
            match (person.mine, person.hue, person.pieces.is_empty()) {
                (true, ..) => drop(ui.weak("(you)")),
                (_, None, _) => drop(ui.weak("not here any more")),
                (_, _, true) => drop(ui.weak("not editing anything")),
                _ => {}
            }
        });
        for p in &person.pieces {
            let right_to_left = egui::Layout::right_to_left(egui::Align::Center);
            // One row high: a layout of the remaining height would take the whole list.
            let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row, right_to_left, |ui| {
                action = action.or(piece_button(ui, person.mine, p));
                let left = egui::Layout::left_to_right(egui::Align::Center);
                ui.with_layout(left, |ui| ui.add(egui::Label::new(&p.label).truncate()));
            });
        }
    }
    action
}

/// "Give back" on mine (greyed while unsaved or recording), "Take over…" on another's.
fn piece_button(ui: &mut egui::Ui, mine: bool, p: &PieceView) -> Option<PeopleAction> {
    if !mine {
        return (pill_button(ui, "Take over…").clicked())
            .then_some(PeopleAction::TakeOver(p.piece));
    }
    let enabled = !p.unsaved && !p.recording;
    let mut button = pill_button_enabled(ui, "Give back", enabled);
    if p.unsaved {
        button = button.on_disabled_hover_text(texts::text("people.save_first"));
    }
    button.clicked().then_some(PeopleAction::GiveBack(p.piece))
}
