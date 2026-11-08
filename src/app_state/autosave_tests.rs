use super::autosave::*;

const A: ChangePair = (1, 1);
const B: ChangePair = (2, 1);

fn clean() -> AutosaveState {
    let mut s = AutosaveState::default();
    s.mark_full(0.0, A);
    s
}

#[test]
fn due_waits_five_seconds_after_the_last_change() {
    let mut s = clean();
    s.note_change(10.0, B);
    assert_eq!(s.due(14.9, B, false, false), None);
    assert_eq!(s.due(15.0, B, false, false), Some(SaveTier::Full));
}

#[test]
fn a_second_change_resets_the_wait() {
    let mut s = clean();
    s.note_change(10.0, B);
    s.note_change(13.0, (3, 1));
    assert_eq!(s.due(15.0, (3, 1), false, false), None);
    assert_eq!(s.due(18.0, (3, 1), false, false), Some(SaveTier::Full));
}

#[test]
fn sixty_seconds_of_editing_forces_a_write() {
    let mut s = clean();
    for second in 1..60 {
        s.note_change(f64::from(second), (second as u64 + 10, 1));
        assert_eq!(
            s.due(f64::from(second), (second as u64 + 10, 1), false, false),
            None
        );
    }
    s.note_change(60.0, (99, 1));
    assert_eq!(s.due(60.0, (99, 1), false, false), Some(SaveTier::Full));
}

#[test]
fn no_change_means_no_write_stopped_or_playing() {
    let s = clean();
    assert_eq!(s.due(1000.0, A, false, false), None);
    assert_eq!(s.due(1000.0, A, true, false), None);
}

#[test]
fn a_blocked_project_is_never_due() {
    let mut s = clean();
    s.note_change(10.0, B);
    assert_eq!(s.due(100.0, B, false, true), None);
}

#[test]
fn one_change_while_playing_writes_once() {
    let mut s = clean();
    s.note_change(10.0, B);
    assert_eq!(s.due(15.0, B, true, false), Some(SaveTier::Model));
    s.mark_model(15.0, B);
    assert_eq!(s.due(500.0, B, true, false), None);
}

#[test]
fn a_stop_after_a_model_write_makes_a_full_write_due() {
    let mut s = clean();
    s.note_change(10.0, B);
    s.mark_model(15.0, B);
    // Stopped now: the full basis is still the old pair, and the quiet time has passed.
    assert_eq!(s.due(30.0, B, false, false), Some(SaveTier::Full));
}

#[test]
fn a_failure_is_new_once_and_retries_after_the_quiet_time() {
    let mut s = clean();
    s.note_change(10.0, B);
    assert!(s.note_failure(15.0, "disk full"));
    assert!(!s.note_failure(20.0, "disk full"));
    assert_eq!(s.due(19.0, B, false, false), None);
    assert!(s.note_failure(25.0, "other"));
}
