use super::*;
use crate::clap_host::PendingUndoEvent::*;

fn undo_depth_after(events: Vec<crate::clap_host::PendingUndoEvent>) -> usize {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    apply_undo_events(&mut app, events);
    app.app_undo_stack.len()
}

#[test]
fn a_begin_and_its_change_made_make_one_undo_entry() {
    assert_eq!(undo_depth_after(vec![BeginChange, ChangeMade]), 1);
    assert_eq!(
        undo_depth_after(vec![BeginChange, ChangeMade, BeginChange, ChangeMade]),
        2,
        "one per pair"
    );
}

#[test]
fn a_change_made_without_a_begin_still_makes_one() {
    assert_eq!(undo_depth_after(vec![ChangeMade]), 1);
    assert_eq!(
        undo_depth_after(vec![BeginChange, ChangeMade, ChangeMade]),
        2
    );
}

#[test]
fn a_cancelled_pair_leaves_no_entry() {
    assert_eq!(undo_depth_after(vec![BeginChange, CancelChange]), 0);
    assert_eq!(undo_depth_after(vec![CancelChange]), 0, "nothing to pop");
}
