use crate::texts::write;
use test_tmp::TestDir;

fn written(set: &str) -> (TestDir, usize) {
    let dir = TestDir::new("piano_texts");
    let n = write(set, dir.path()).unwrap();
    (dir, n)
}

#[test]
fn every_shipped_set_gets_a_readme_and_a_licence() {
    for set in [
        "grand",
        "electric",
        "upright",
        "harpsichord",
        "trumpet",
        "tenor_sax",
        "clarinet",
        "flute",
        "bassoon",
        "oboe",
        "horn",
        "tuba",
        "trombone",
        "trumpet_straight",
        "trumpet_harmon",
    ] {
        let (dir, n) = written(set);
        assert!(n >= 2, "{set}");
        assert!(
            dir.join("README").is_file() && dir.join("LICENSE").is_file(),
            "{set}"
        );
    }
}

#[test]
fn the_uprights_credits_name_both_sources_and_what_was_changed() {
    let (dir, _) = written("upright");
    let credits = std::fs::read_to_string(dir.join("CREDITS.txt")).unwrap();
    for needle in [
        "Notes: Meta Piano (Meta Open Sound), CC0 1.0",
        "Key-release and pedal noises: Upright Piano, Knight, Versilian Community Sample Library (VCSL)",
        "sampled by Simon Dalzell, CC0 1.0",
        "github.com/facebookincubator/Meta-open-sound",
        "github.com/sgossner/VCSL",
        "thinned to every third key",
        "re-encoded to Ogg Vorbis",
    ] {
        assert!(credits.contains(needle), "missing: {needle}");
    }
    let licence = std::fs::read_to_string(dir.join("LICENSE")).unwrap();
    assert!(licence.contains("CC0 1.0 Universal"));
}

#[test]
fn a_trial_set_gets_no_texts() {
    assert_eq!(written("upright-knight").1, 0);
}
