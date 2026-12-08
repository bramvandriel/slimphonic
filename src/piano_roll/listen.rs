//! The Listen tool in the note grid: a primary press held on a note sounds that note, a press
//! held on empty space scrubs, sounding the notes under a vertical line at the pointer. The
//! panel only reports the wanted set (`PanelResult::listened`); the window sends the
//! difference to the instrument. Time does not run and nothing is edited.

use crate::midi_clip::MidiNote;
use crate::ui::TimelineView;
use eframe::egui;

/// The `(pitch, velocity)` pairs a Listen press wants sounding this frame, empty when none is
/// held on the grid or the song plays. `visible` is the part of `grid_rect` on screen;
/// `note_rect` is where a note is drawn.
#[allow(clippy::too_many_arguments)]
pub(super) fn wanted(
    ui: &egui::Ui,
    response: &egui::Response,
    painter: &egui::Painter,
    grid_rect: egui::Rect,
    visible: egui::Rect,
    view: TimelineView,
    notes: &[MidiNote],
    note_rect: impl Fn(&MidiNote) -> egui::Rect,
    transport_playing: bool,
) -> Vec<(u8, u8)> {
    let (down, origin, at) = ui.input(|i| {
        (
            i.focused && i.pointer.button_down(egui::PointerButton::Primary),
            i.pointer.press_origin(),
            i.pointer.latest_pos(),
        )
    });
    let Some(origin) = origin.filter(|o| {
        down && !transport_playing && response.is_pointer_button_down_on() && visible.contains(*o)
    }) else {
        return Vec::new();
    };
    // reads every note: a locked off-scale note sounds like any other
    if let Some(hit) = notes.iter().find(|n| note_rect(n).contains(origin)) {
        return vec![(hit.note, hit.velocity)];
    }
    let x = at
        .unwrap_or(origin)
        .x
        .clamp(visible.left(), visible.right());
    crate::ui::CutLine::paint(painter, x, grid_rect.top(), grid_rect.bottom());
    let beat = view.x_to_beat(grid_rect, x);
    let mut out: Vec<(u8, u8)> = Vec::new();
    // reads every note: the scrub sounds the locked ones too
    for n in notes
        .iter()
        .filter(|n| n.start_beat <= beat && beat < n.start_beat + n.length_beats)
    {
        match out.iter_mut().find(|(p, _)| *p == n.note) {
            Some(e) => e.1 = e.1.max(n.velocity),
            None => out.push((n.note, n.velocity)),
        }
    }
    out
}
