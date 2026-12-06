use super::*;

fn control_at(base: f32) -> EffectControl {
    crate::ui::panel_probe::probe_controls_from([("X", 0.0, 20.0, base)]).remove(0)
}

#[test]
fn a_drag_on_a_heard_picture_moves_the_base_by_what_it_moved_the_drawn_value() {
    // Base 10, heard 14, dragged to 16: the base moves by 2.
    assert_eq!(control_at(10.0).rebased(14.0, 16.0), 12.0);
}

#[test]
fn with_nothing_heard_the_dragged_value_is_written_exactly() {
    assert_eq!(control_at(10.0).rebased(10.0, 13.37), 13.37);
}

#[test]
fn a_rebased_value_stays_in_the_range() {
    assert_eq!(control_at(10.0).rebased(14.0, 40.0), 20.0);
    assert_eq!(control_at(10.0).rebased(14.0, -40.0), 0.0);
}
