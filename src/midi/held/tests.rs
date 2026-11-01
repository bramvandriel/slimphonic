use super::*;

#[test]
fn the_instrument_channel_of_a_note_on_comes_back_from_its_note_off() {
    let mut held = HeldNotes::default();
    let track = TrackHandle::new(1);
    held.note_on(2, 5, 60, 3, std::slice::from_ref(&track));
    let (channel, handles) = held.note_off(2, 5, 60);
    assert_eq!(channel, 3);
    assert_eq!(handles.len(), 1);
    assert!(held.is_empty());
}

#[test]
fn release_all_returns_each_notes_instrument_channel() {
    let mut held = HeldNotes::default();
    let track = TrackHandle::new(1);
    held.note_on(2, 5, 60, 3, std::slice::from_ref(&track));
    held.note_on(2, 5, 62, 0, std::slice::from_ref(&track));
    let mut released: Vec<(u8, u8)> = held
        .release_all()
        .iter()
        .map(|r| (r.note, r.instrument_channel))
        .collect();
    released.sort();
    assert_eq!(released, [(60, 3), (62, 0)]);
}
