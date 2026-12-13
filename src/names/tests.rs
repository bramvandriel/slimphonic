//! Test-only: a display name made a file stem, and a free file or display name.

use std::collections::HashSet;

use super::*;

#[test]
fn every_path_separator_and_forbidden_character_becomes_an_underscore() {
    assert_eq!(file_stem("AC/DC"), "AC_DC");
    assert_eq!(file_stem("a\\b"), "a_b");
    for c in FORBIDDEN_CHARS {
        assert_eq!(file_stem(&format!("a{c}b")), "a_b", "{c:?}");
    }
    assert_eq!(file_stem("Lead\tSynth"), "Lead_Synth");
}

#[test]
fn a_parent_folder_name_never_survives() {
    assert_eq!(file_stem("../../x"), "_.._x");
    assert_eq!(file_stem(".."), "Untitled");
    assert_eq!(file_stem("."), "Untitled");
    assert_eq!(file_stem(".hidden"), "hidden");
    assert!(!file_stem("../x").contains('/'));
}

#[test]
fn leading_and_trailing_dots_and_spaces_go() {
    assert_eq!(file_stem("  ..hidden.. "), "hidden");
    assert_eq!(file_stem("Song. . "), "Song");
    assert_eq!(file_stem("v1.2 mix"), "v1.2 mix");
}

#[test]
fn windows_device_names_get_a_prefix() {
    assert_eq!(file_stem("CON"), "_CON");
    assert_eq!(file_stem("nul.x"), "_nul.x");
    assert_eq!(file_stem("Com1"), "_Com1");
    assert_eq!(file_stem("CONSOLE"), "CONSOLE");
}

#[test]
fn an_empty_name_gets_the_fallback() {
    for name in ["", "   ", "...", "\u{202E}"] {
        assert_eq!(file_stem(name), "Untitled", "{name:?}");
    }
}

#[test]
fn a_very_long_name_is_cut_on_a_character_boundary() {
    let stem = file_stem(&"é".repeat(300));
    assert!(stem.len() <= STEM_BYTES, "{}", stem.len());
    assert!(stem.chars().all(|c| c == 'é'));
    assert_eq!(file_stem(&"x".repeat(300)).len(), STEM_BYTES);
}

#[test]
fn other_scripts_and_punctuation_are_kept() {
    for name in [
        "Gitarre – Übung",
        "ドラム",
        "Café ♪",
        "Bass (DI)",
        "Kick & Snare",
        "M4_1+2",
    ] {
        assert_eq!(file_stem(name), name);
    }
}

#[test]
fn a_free_display_name_is_kept_and_a_taken_one_numbered() {
    let taken: HashSet<&str> = ["Bass", "Bass 1"].into();
    assert_eq!(
        make_unique_name("Lead", |n| taken.contains(n)).as_deref(),
        Some("Lead")
    );
    assert_eq!(
        make_unique_name("Bass", |n| taken.contains(n)).as_deref(),
        Some("Bass 2")
    );
    assert_eq!(make_unique_name("Bass", |_| true), None);
}

#[test]
fn unique_names_count_up_before_the_extension() {
    let taken: HashSet<&str> = ["x.wav", "x (2).wav", "pack.tar.gz", "noext"].into();
    let is_taken = |n: &str| taken.contains(n);
    assert_eq!(unique_name("y.wav", is_taken), "y.wav");
    assert_eq!(unique_name("x.wav", is_taken), "x (3).wav");
    assert_eq!(unique_name("pack.tar.gz", is_taken), "pack (2).tar.gz");
    assert_eq!(unique_name("noext", is_taken), "noext (2)");
}

#[test]
fn two_reservations_of_one_name_get_two_names() {
    let mut reserved: HashSet<String> = HashSet::new();
    let first = unique_name("kick.wav", |n| reserved.contains(n));
    reserved.insert(first.clone());
    let second = unique_name("kick.wav", |n| reserved.contains(n));
    assert_eq!(
        (first.as_str(), second.as_str()),
        ("kick.wav", "kick (2).wav")
    );
}

#[test]
fn a_unique_name_of_a_long_name_stays_within_the_limit() {
    let long = safe_file_name(&format!("{}.wav", "a".repeat(400)), "x", MAX_NAME_BYTES);
    let next = unique_name(&long, |n| n == long);
    assert!(
        next.len() <= MAX_NAME_BYTES && next.ends_with(" (2).wav"),
        "{next}"
    );
}

#[test]
fn a_unique_name_of_a_name_that_is_nearly_all_extension_does_not_underflow() {
    let name = format!("a.{}", "b".repeat(197));
    let next = unique_name(&name, |n| n == name);
    assert!(
        next.ends_with(" (2).".to_string().as_str()) || next.contains("(2)"),
        "{next}"
    );
}

#[test]
fn a_typed_file_name_is_refused_for_what_other_systems_forbid() {
    for c in FORBIDDEN_CHARS {
        let why = refuse_as_file_name(&format!("a{c}b")).unwrap_err();
        assert_eq!(why, format!("can't contain '{c}'"));
    }
    assert!(refuse_as_file_name("a\tb").is_err());
    assert!(refuse_as_file_name("kick.").is_err());
    assert!(refuse_as_file_name("kick ").is_err());
    assert!(refuse_as_file_name(".hidden").is_err());
    assert!(refuse_as_file_name("..").is_err());
    for reserved in ["CON", "nul", "NUL.wav", "Com1.tar.gz", "lpt9 .x"] {
        assert!(refuse_as_file_name(reserved).is_err(), "{reserved:?}");
    }
    for fine in ["kick.wav", "Größe", "CONSOLE.wav", "v1.2 mix", "NULL"] {
        assert!(refuse_as_file_name(fine).is_ok(), "{fine:?}");
    }
}

#[test]
fn a_name_ending_in_a_lowercase_letter_after_a_digit_groups_under_the_name_without_it() {
    for (name, stem) in [
        ("Vox take 261207 02b", Some("Vox take 261207 02")),
        ("sample 03a", Some("sample 03")),
        ("Loop a", None),
        ("Kick 1", None),
        ("Kick 1ab", None),
        ("02B", None),
        ("b", None),
        ("", None),
        ("Größe 2ä", None),
    ] {
        assert_eq!(letter_group(name), stem, "{name:?}");
    }
}
