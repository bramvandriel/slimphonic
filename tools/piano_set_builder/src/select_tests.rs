use crate::select::*;
use test_tmp::TestDir;

/// Eight layers over the velocities 1..=127, the first and last wide as in the real source.
fn eight() -> Vec<VelocityRange> {
    [
        (1, 15),
        (16, 30),
        (31, 45),
        (46, 60),
        (61, 80),
        (81, 100),
        (101, 115),
        (116, 127),
    ]
    .iter()
    .enumerate()
    .map(|(layer, &(lo, hi))| VelocityRange {
        layer: layer as u32,
        lo,
        hi,
    })
    .collect()
}

#[test]
fn three_layers_hold_the_even_velocity_targets_and_keep_the_softest_and_the_hardest() {
    assert_eq!(choose_layers(&eight(), 3).unwrap(), vec![0, 4, 7]);
}

#[test]
fn four_layers_hold_the_even_velocity_targets_and_keep_the_softest_and_the_hardest() {
    assert_eq!(choose_layers(&eight(), 4).unwrap(), vec![0, 3, 5, 7]);
}

#[test]
fn five_layers_hold_the_even_velocity_targets_and_keep_the_softest_and_the_hardest() {
    assert_eq!(choose_layers(&eight(), 5).unwrap(), vec![0, 2, 4, 5, 7]);
}

#[test]
fn as_many_layers_as_the_source_has_keeps_them_all_without_repeating_one() {
    assert_eq!(choose_layers(&eight()[..3], 3).unwrap(), vec![0, 1, 2]);
}

#[test]
fn fewer_source_layers_than_asked_for_is_an_error() {
    assert!(choose_layers(&eight()[..2], 3)
        .unwrap_err()
        .contains("2 layers"));
}

#[test]
fn a_layers_centre_is_the_middle_of_its_range_rounded_up() {
    let r = |lo, hi| VelocityRange { layer: 0, lo, hi };
    assert_eq!(r(1, 26).centre(), 14);
    assert_eq!(r(120, 127).centre(), 124);
    assert_eq!(r(27, 32).centre(), 30);
}

fn notes_in(dir: &TestDir, names: &[&str]) -> Vec<SourceNote> {
    names
        .iter()
        .map(|n| {
            let path = dir.join(n);
            std::fs::write(&path, b"x").unwrap();
            SourceNote {
                midi: 21,
                layer: 0,
                path,
            }
        })
        .collect()
}

#[test]
fn layer_ranges_come_from_the_sfz_note_regions_and_skip_the_pedal_resonance_copies() {
    let dir = TestDir::new("piano_ranges");
    let notes = notes_in(&dir, &["021_A0v01.wav", "021_A0v02.wav"]);
    let sfz = dir.join("p.sfz");
    std::fs::write(
        &sfz,
        "<group> volume=0\n\
         <region> sample=021_A0v01.wav lokey=21 hikey=21 lovel=1 hivel=26 pitch_keycenter=21\n\
         <region> sample=021_A0v02.wav lokey=21 hikey=21 lovel=27 pitch_keycenter=21\n\
         <group> locc64=22\n\
         <region> sample=021_A0v01.wav lokey=24 hikey=24 lovel=1 pitch_keycenter=21\n",
    )
    .unwrap();
    let ranges = layer_ranges(&sfz, &notes).unwrap();
    assert_eq!(
        ranges,
        vec![
            VelocityRange {
                layer: 0,
                lo: 1,
                hi: 26
            },
            VelocityRange {
                layer: 1,
                lo: 27,
                hi: 127
            }
        ]
    );
}

#[test]
fn a_missing_sfz_is_an_error_naming_it() {
    let err = layer_ranges(std::path::Path::new("/no/such/piano.sfz"), &[]).unwrap_err();
    assert!(err.contains("/no/such/piano.sfz"), "{err}");
}

#[test]
fn an_sfz_naming_a_note_file_the_source_lacks_is_an_error_naming_the_file() {
    let dir = TestDir::new("piano_ranges_missing");
    let notes = notes_in(&dir, &["021_A0v01.wav"]);
    let sfz = dir.join("p.sfz");
    std::fs::write(
        &sfz,
        "<region> sample=021_A0v01.wav lovel=1 hivel=63\n\
         <region> sample=..\\notes\\021_A0v02.wav lovel=64 hivel=127\n",
    )
    .unwrap();
    let err = layer_ranges(&sfz, &notes).unwrap_err();
    assert!(err.contains("021_A0v02.wav"), "{err}");
}

#[test]
fn one_layer_with_two_ranges_in_the_sfz_is_an_error() {
    let dir = TestDir::new("piano_ranges_clash");
    let notes = notes_in(&dir, &["021_A0v01.wav"]);
    let sfz = dir.join("p.sfz");
    std::fs::write(
        &sfz,
        "<region> sample=021_A0v01.wav lovel=1 hivel=63\n\
         <region> sample=021_A0v01.wav lovel=1 hivel=70\n",
    )
    .unwrap();
    assert!(layer_ranges(&sfz, &notes).unwrap_err().contains("two"));
}

#[test]
fn level_factors_are_read_per_root_and_layer_skipping_comments() {
    let dir = TestDir::new("piano_factors");
    let path = dir.join("vol.txt");
    std::fs::write(
        &path,
        "#Key Volume(db)\nOFFSET   0.0\n021_A0  +17.50 +12.20 -1.40\n024_C1  +13.30 +10.50 -0.70\n",
    )
    .unwrap();
    let table = read_level_factors(&path).unwrap();
    assert_eq!(table[&21], vec![17.5, 12.2, -1.4]);
    assert_eq!(table[&24], vec![13.3, 10.5, -0.7]);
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

#[test]
fn a_name_pattern_reads_the_key_and_layer_of_the_meta_piano_files() {
    let p = "INSPiano_Vel{layer}_{note}_01.wav";
    assert_eq!(
        parse_named_file(p, 0, "INSPiano_Vel01_A0_01.wav"),
        Some((21, Some(0)))
    );
    assert_eq!(
        parse_named_file(p, 0, "INSPiano_Vel04_As0_01.wav"),
        Some((22, Some(3)))
    );
    assert_eq!(
        parse_named_file(p, 0, "INSPiano_Vel02_C4_01.wav"),
        Some((60, Some(1)))
    );
    assert_eq!(
        parse_named_file(p, 0, "INSPiano_Vel01_C8_01.wav"),
        Some((108, Some(0)))
    );
    assert_eq!(
        parse_named_file(p, 0, "INSPiano_Vel00_C4_01.wav"),
        None,
        "layers count from 1"
    );
    assert_eq!(parse_named_file(p, 0, "INSPiano_Vel01_C4_02.wav"), None);
    assert_eq!(parse_named_file(p, 0, "SHA256SUMS"), None);
}

#[test]
fn a_name_pattern_with_an_octave_offset_reads_the_knight_files() {
    let p = "Player_vl{layer}_rr1_{note}.wav";
    assert_eq!(
        parse_named_file(p, 1, "Player_vl1_rr1_A-1.wav"),
        Some((21, Some(0)))
    );
    assert_eq!(
        parse_named_file(p, 1, "Player_vl2_rr1_C#0.wav"),
        Some((25, Some(1)))
    );
    assert_eq!(
        parse_named_file(p, 1, "Player_vl1_rr1_C7.wav"),
        Some((108, Some(0)))
    );
    assert_eq!(
        parse_named_file("Player_rel_rr1_{note}.wav", 1, "Player_rel_rr1_B6.wav"),
        Some((107, None))
    );
    assert_eq!(parse_named_file(p, 1, "Player_vl1_rr1_H2.wav"), None);
}
