use super::*;
use crate::audio::TrackHandle;
use std::sync::Arc;

fn reached(track: &Arc<TrackHandle>) -> [HeldCopy; 1] {
    [(LiveTarget::Track(track.clone()), LiveSource::NONE)]
}

#[test]
fn the_instrument_channel_of_a_note_on_comes_back_from_its_note_off() {
    let mut held = DownKeys::default();
    let track = TrackHandle::new(1);
    held.note_on(2, 5, 60, 3, &reached(&track));
    let released = held.note_off(2, 5, 60).unwrap();
    assert_eq!(released.instrument_channel, 3);
    assert_eq!(released.copies.len(), 1);
    assert!(held.is_empty());
}

#[test]
fn release_all_returns_each_notes_instrument_channel() {
    let mut held = DownKeys::default();
    let track = TrackHandle::new(1);
    held.note_on(2, 5, 60, 3, &reached(&track));
    held.note_on(2, 5, 62, 0, &reached(&track));
    let mut released: Vec<(u8, u8)> = held
        .release_all()
        .iter()
        .map(|r| (r.note, r.instrument_channel))
        .collect();
    released.sort();
    assert_eq!(released, [(60, 3), (62, 0)]);
}

#[test]
fn copies_of_looks_up_a_held_note_without_releasing_it() {
    let mut held = DownKeys::default();
    let track = TrackHandle::new(1);
    held.note_on(2, 5, 60, 5, &reached(&track));
    let (channel, copies) = held.copies_of(2, 5, 60).unwrap();
    assert_eq!((channel, copies.len()), (5, 1));
    assert!(held.copies_of(2, 6, 60).is_none(), "another channel's key");
    assert!(!held.is_empty());
}
