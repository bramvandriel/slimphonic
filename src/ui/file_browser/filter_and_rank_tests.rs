use super::*;

#[test]
fn prefix_matches_come_first_alphabetically_then_substring_matches() {
    // "Bram" ranks BramAaa/BramBbb/Bramsterdam ahead of "Different
    // than Bram"/"Similar to Bram", each group alphabetical.
    let items = [
        "Bramsterdam filter",
        "Different than Bram filter",
        "BramBbb filter",
        "Similar to Bram filter",
        "BramAaa filter",
    ];
    let ranked: Vec<&str> = filter_and_rank(&items, "Bram", |s| s)
        .into_iter()
        .copied()
        .collect();
    assert_eq!(
        ranked,
        vec![
            "BramAaa filter",
            "BramBbb filter",
            "Bramsterdam filter",
            "Different than Bram filter",
            "Similar to Bram filter"
        ]
    );
}

#[test]
fn matching_is_case_insensitive() {
    let items = ["REVERB", "delay", "Bram Reverb"];
    let ranked: Vec<&str> = filter_and_rank(&items, "reverb", |s| s)
        .into_iter()
        .copied()
        .collect();
    assert_eq!(ranked, vec!["REVERB", "Bram Reverb"]);
}

#[test]
fn empty_query_returns_everything_unranked() {
    let items = ["Zebra", "Apple", "Mango"];
    let ranked: Vec<&str> = filter_and_rank(&items, "", |s| s)
        .into_iter()
        .copied()
        .collect();
    assert_eq!(
        ranked,
        vec!["Zebra", "Apple", "Mango"],
        "an empty query shouldn't reorder anything"
    );
}

#[test]
fn no_matches_returns_empty() {
    let items = ["Zebra", "Apple"];
    assert!(filter_and_rank(&items, "xyz", |s| s).is_empty());
}

/// One character behaves like an empty query; two starts filtering.
#[test]
fn a_single_character_query_does_not_filter_yet() {
    let items = ["Kick", "Snare", "Hat"];
    let ranked: Vec<&str> = filter_and_rank(&items, "K", |s| s)
        .into_iter()
        .copied()
        .collect();
    assert_eq!(
        ranked,
        vec!["Kick", "Snare", "Hat"],
        "one character shouldn't filter or reorder anything yet"
    );

    let ranked: Vec<&str> = filter_and_rank(&items, "Ki", |s| s)
        .into_iter()
        .copied()
        .collect();
    assert_eq!(
        ranked,
        vec!["Kick"],
        "two characters should start filtering as usual"
    );
}
