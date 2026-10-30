use super::*;

#[test]
fn the_tracks_pane_scrolls_nine_bars_past_the_song() {
    // An empty song keeps the fixed span plus overscroll.
    assert_eq!(tracks_timeline_bars(1.0, 8.0), 12.0);
    // A 6-bar song inside the fixed span still gets 9 bars past it.
    assert_eq!(tracks_timeline_bars(6.0, 8.0), 15.0);
    // A long song: 9 bars past its end.
    assert_eq!(tracks_timeline_bars(40.0, 40.0), 49.0);
}
