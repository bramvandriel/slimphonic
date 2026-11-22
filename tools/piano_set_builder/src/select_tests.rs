use crate::select::*;
use test_tmp::TestDir;

const LEVELS: [f32; 16] = [
    -40.0, -37.0, -35.0, -30.0, -28.0, -26.0, -23.5, -20.0, -18.0, -15.0, -14.0, -12.0, -11.0,
    -10.0, -9.0, -8.0,
];

#[test]
fn three_layers_are_the_ones_nearest_even_loudness_steps() {
    assert_eq!(choose_layers(&LEVELS, 3).unwrap(), vec![0, 6, 15]);
}

#[test]
fn four_layers_are_the_ones_nearest_even_loudness_steps() {
    assert_eq!(choose_layers(&LEVELS, 4).unwrap(), vec![0, 3, 8, 15]);
}

#[test]
fn five_layers_are_the_ones_nearest_even_loudness_steps() {
    assert_eq!(choose_layers(&LEVELS, 5).unwrap(), vec![0, 3, 6, 9, 15]);
}

#[test]
fn layers_of_equal_level_are_still_distinct() {
    assert_eq!(choose_layers(&[-20.0; 4], 3).unwrap(), vec![0, 1, 2]);
}

#[test]
fn fewer_source_layers_than_asked_for_is_an_error() {
    assert!(choose_layers(&[-20.0, -10.0], 3)
        .unwrap_err()
        .contains("2 layers"));
}

#[test]
fn a_source_file_name_gives_its_root_and_layer() {
    assert_eq!(parse_note_file("021_A0v01.flac"), Some((21, 0)));
    assert_eq!(parse_note_file("075_D#5v16.flac"), Some((75, 15)));
    assert_eq!(parse_note_file("108_C8v07.ogg"), Some((108, 6)));
    for other in [
        "harmV3A0.flac",
        "harmLD#1.flac",
        "rel12.flac",
        "pedalD1.flac",
        "021_A0v01.txt",
        "021_A0.flac",
        "A0v01.flac",
    ] {
        assert_eq!(parse_note_file(other), None, "{other}");
    }
}

#[test]
fn scanning_a_missing_source_names_the_path() {
    let err = scan_source(std::path::Path::new("/no/such/piano/source")).unwrap_err();
    assert!(err.contains("/no/such/piano/source"), "{err}");
}

#[test]
fn scanning_lists_the_notes_and_skips_the_other_files() {
    let dir = TestDir::new("piano_scan");
    for name in [
        "021_A0v01.wav",
        "021_A0v02.wav",
        "024_C1v01.wav",
        "rel1.wav",
        "notes.txt",
    ] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    let notes = scan_source(&dir).unwrap();
    let keys: Vec<(u8, u32)> = notes.iter().map(|n| (n.midi, n.layer)).collect();
    assert_eq!(keys, vec![(21, 0), (21, 1), (24, 0)]);
}
