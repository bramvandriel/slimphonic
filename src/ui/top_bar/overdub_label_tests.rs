use crate::app_midi_record::overdub_label_shown;

#[test]
fn overdub_label_only_with_loop_and_midi_take() {
    assert!(overdub_label_shown(true, true, false));
    assert!(!overdub_label_shown(false, true, false), "no MIDI take");
    assert!(!overdub_label_shown(true, false, false), "no loop range");
    assert!(
        !overdub_label_shown(true, true, true),
        "audio records: no wrap"
    );
}
