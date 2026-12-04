use super::*;

#[test]
fn a_sample_stem_shows_without_a_hash_of_each_of_the_four_lengths() {
    for digits in [8, 16, 32, 64] {
        let stem = format!("kick-{}", &"0123abcd".repeat(8)[..digits]);
        assert_eq!(sample_stem_without_hash(&stem), "kick");
        assert_eq!(split_trailing_hash(&stem).unwrap().0, "kick");
    }
}

#[test]
fn a_stem_that_only_looks_like_it_has_a_hash_is_unchanged() {
    for stem in [
        "my-song",
        "take-12345678x",
        "-0123abcd",
        "kick-0123ABCD",
        "kick-0123abc",
        "kick-0123abcd0123abc",
    ] {
        assert_eq!(sample_stem_without_hash(stem), stem);
        assert_eq!(split_trailing_hash(stem), None);
    }
}
