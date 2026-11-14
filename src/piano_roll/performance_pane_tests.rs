use super::edit_ops::tests::note;
use super::performance_pane::{test_geometry, CELL_WIDTH, KNOB_SIZE, TITLE_WIDTH};
use super::pointer_and_key_tests::{button, key, Harness};
use super::*;
use crate::edit_history::UndoStep;
use crate::midi_performance::MidiEffects;
use crate::ui::widgets::{KNOB_SPACING, PANE_MARGIN, PANE_RIGHT_MARGIN};

/// A harness at the window's own size, measuring with the app's fonts, after one frame so
/// the pane's geometry is known.
fn rig(clip: &mut MidiClip) -> Harness {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    h.frame(clip, Vec::new());
    h
}

fn rect(h: &Harness, key: &str) -> egui::Rect {
    test_geometry::get(&h.ctx, key)
}

/// Clicks the centre of the part the pane noted as `part`.
fn click(h: &mut Harness, clip: &mut MidiClip, part: &str) {
    let at = rect(h, part).center();
    h.frame(clip, vec![egui::Event::PointerMoved(at), button(true, at)]);
    h.frame(clip, vec![button(false, at)]);
}

/// Drags up from the centre of `part` over several frames, each moving the pointer a little.
fn drag_up(h: &mut Harness, clip: &mut MidiClip, part: &str) {
    let from = rect(h, part).center();
    h.frame(
        clip,
        vec![egui::Event::PointerMoved(from), button(true, from)],
    );
    let mut at = from;
    for _ in 0..6 {
        at.y -= 8.0;
        h.frame(clip, vec![egui::Event::PointerMoved(at)]);
    }
    h.frame(clip, vec![button(false, at)]);
}

fn undo(clip: &mut MidiClip) {
    clip.step_history(UndoStep::Undo);
}

fn performing(clip: &mut MidiClip) {
    clip.performance.enabled = true;
    clip.performance.velocity.enabled = true;
}

#[test]
fn clicking_the_master_switch_turns_the_performance_on_as_one_undo_step_and_undo_turns_it_off_again(
) {
    let mut clip = MidiClip::new(1, "P".to_string());
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "master");
    assert!(clip.performance.enabled);
    undo(&mut clip);
    assert!(!clip.performance.enabled);
    assert!(!clip.history.can_undo(), "the click was one step");
}

#[test]
fn a_drag_on_the_range_knob_is_one_undo_step_however_many_frames_it_lasts() {
    let mut clip = MidiClip::new(1, "P".to_string());
    performing(&mut clip);
    let mut h = rig(&mut clip);
    drag_up(&mut h, &mut clip, "velocity_range");
    assert_ne!(
        clip.performance.velocity.range, 1.0,
        "the drag moved the Range"
    );
    undo(&mut clip);
    assert_eq!(clip.performance.velocity.range, 1.0);
    assert!(!clip.history.can_undo(), "the whole drag was one step");
}

#[test]
fn the_velocity_controls_take_no_input_while_velocity_or_the_master_is_off() {
    for (master, section) in [(true, false), (false, true)] {
        let mut clip = MidiClip::new(1, "P".to_string());
        clip.performance.enabled = master;
        clip.performance.velocity.enabled = section;
        let mut h = rig(&mut clip);
        drag_up(&mut h, &mut clip, "velocity_range");
        drag_up(&mut h, &mut clip, "velocity_offset");
        let velocity = clip.performance.velocity;
        assert_eq!(
            (velocity.range, velocity.offset),
            (1.0, 0),
            "master {master}, Velocity {section}"
        );
        assert!(!clip.history.can_undo());
    }
}

#[test]
fn unchecking_midi_effects_sets_bypass_as_one_undo_step() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "midi_effects");
    assert_eq!(clip.midi_effects, MidiEffects::Bypass);
    undo(&mut clip);
    assert_eq!(clip.midi_effects, MidiEffects::Follow);
    assert!(!clip.history.can_undo());
}

#[test]
fn a_note_edit_after_a_pane_edit_undoes_in_order() {
    let mut clip = MidiClip::new(1, "P".to_string());
    *clip.notes = vec![note(1, 60, 0.0, 1.0)];
    clip.selected_notes = [1u64].into_iter().collect();
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "master");
    h.frame(&mut clip, vec![key(egui::Key::Delete)]);
    assert!(clip.notes.is_empty() && clip.performance.enabled);
    undo(&mut clip);
    assert_eq!(clip.notes.len(), 1, "the note step undoes first");
    assert!(clip.performance.enabled, "and keeps the pane's value");
    undo(&mut clip);
    assert_eq!(clip.notes.len(), 1, "the pane step keeps the note");
    assert!(!clip.performance.enabled);
}

/// The widest titles and captions the pane's sections will have, a third knob after the
/// Velocity row's two, and a row of them inside the pane's frame.
#[test]
fn a_section_row_of_three_knobs_fits_the_pane() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let h = rig(&mut clip);
    let width = |text: &str, style: egui::TextStyle| {
        let font = style.resolve(&h.ctx.global_style());
        h.ctx.fonts_mut(|f| {
            f.layout_no_wrap(text.into(), font, egui::Color32::WHITE)
                .size()
                .x
        })
    };
    for title in ["Chance", "Arp", "Strum", "Flam", "Humanize", "Velocity"] {
        assert!(
            width(title, egui::TextStyle::Body) <= TITLE_WIDTH,
            "{title}"
        );
    }
    for caption in [
        "Range", "Offset", "Timing", "Length", "Velocity", "Release", "Pan", "Tuning",
    ] {
        assert!(
            width(caption, egui::TextStyle::Small) <= CELL_WIDTH,
            "{caption}"
        );
    }
    let content_right = rect(&h, "pane").right() - PANE_RIGHT_MARGIN;
    let third_cell_right =
        rect(&h, "velocity_offset").center().x + CELL_WIDTH / 2.0 + KNOB_SPACING + CELL_WIDTH;
    assert!(
        third_cell_right <= content_right,
        "a third knob's cell ends at {third_cell_right}, the pane's content at {content_right}"
    );
}

/// Six section rows (Humanize on two lines), a foot and the MIDI effects checkbox fit the
/// pane at the window's size, with room for the Instrument row above the toolbar.
#[test]
fn six_section_rows_a_foot_and_the_checkbox_fit_the_pane_height() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let h = rig(&mut clip);
    let pane = rect(&h, "pane");
    let row = rect(&h, "row");
    let checkbox = rect(&h, "midi_effects");
    let header = row.top() - pane.top();
    let lines = 7.0 * (row.height() + KNOB_SPACING);
    let foot = KNOB_SIZE.px() + PANE_MARGIN;
    let checkbox_room = pane.bottom() - checkbox.top();
    let instrument_row = 32.0;
    let needed = header + lines + foot + checkbox_room + instrument_row;
    assert!(
        needed <= pane.height(),
        "needs {needed} of {}",
        pane.height()
    );
}

#[test]
fn the_grid_is_as_wide_as_before_the_pane_at_the_default_window_size() {
    let ctx = crate::fonts::context();
    let mut before = 0.0;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(700.0, WINDOW_SIZE.y),
        )),
        ..Default::default()
    };
    let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| before = ui.available_width());
    });
    let mut clip = MidiClip::new(1, "P".to_string());
    let _h = rig(&mut clip);
    assert_eq!(clip.last_grid_width_px, before);
}

#[test]
fn the_elements_of_the_velocity_row_share_one_vertical_centre() {
    let mut clip = MidiClip::new(1, "P".to_string());
    performing(&mut clip);
    let h = rig(&mut clip);
    let centre = rect(&h, "row_title").center().y;
    for part in ["row_switch", "velocity_range", "velocity_offset"] {
        let y = rect(&h, part).center().y;
        assert!(
            (y - centre).abs() <= 0.5,
            "{part} at {y}, the title at {centre}"
        );
    }
}
