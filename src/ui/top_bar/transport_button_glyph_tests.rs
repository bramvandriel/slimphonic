#[test]
fn the_play_button_shows_pause_while_playing() {
    use crate::ui::icons::PaintedIcon::{Pause, Play};
    assert_eq!(super::play_button_face(false).0, Play);
    assert_eq!(super::play_button_face(true).0, Pause);
}
