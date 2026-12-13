use crate::app_midi_record::overdub_label_shown;

#[test]
fn overdub_label_only_with_loop_and_midi_take() {
    assert!(overdub_label_shown(true, true));
    assert!(!overdub_label_shown(false, true), "no MIDI take");
    assert!(!overdub_label_shown(true, false), "no loop range");
}
