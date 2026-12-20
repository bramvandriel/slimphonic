use crate::cli::*;
use crate::cut::Length;
use crate::encode::Codec;
use test_tmp::TestDir;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn the_options_parse_with_the_documented_defaults() {
    let a = parse_args(&args(&["--source", "/s", "--out", "/o"])).unwrap();
    assert_eq!(
        (a.layers(), a.length(), a.codec),
        (4, Length::Medium, Codec::Vorbis(0.6))
    );
    let a = parse_args(&args(&[
        "--source", "/s", "--out", "/o", "--layers", "5", "--length", "long", "--codec", "wav",
    ]))
    .unwrap();
    assert_eq!(
        (a.layers(), a.length(), a.codec),
        (5, Length::Long, Codec::Wav)
    );
    let one = parse_args(&args(&["--source", "/s", "--out", "/o", "--layers", "1"])).unwrap();
    assert_eq!(one.layers(), 1);
}

#[test]
fn a_bad_or_missing_option_is_named() {
    assert!(parse_args(&args(&["--out", "/o"]))
        .unwrap_err()
        .contains("--source"));
    assert!(parse_args(&args(&["--source", "/s"]))
        .unwrap_err()
        .contains("--out"));
    let bad = args(&["--source", "/s", "--out", "/o", "--layers", "7"]);
    assert!(parse_args(&bad).unwrap_err().contains("--layers"));
    let bad = args(&["--source", "/s", "--out", "/o", "--length", "huge"]);
    assert!(parse_args(&bad).unwrap_err().contains("--length"));
    assert!(parse_args(&args(&["--sauce", "/s"]))
        .unwrap_err()
        .contains("--sauce"));
}

#[test]
fn a_missing_source_names_the_path() {
    let err = check_source(std::path::Path::new("/no/such/source")).unwrap_err();
    assert!(err.contains("/no/such/source"), "{err}");
}

#[test]
fn an_out_folder_inside_a_repository_is_refused_unless_allowed() {
    let repo = TestDir::new("piano_repo");
    std::fs::create_dir(repo.join(".git")).unwrap();
    let inside = repo.join("sounds/grand");
    let err = check_out(&inside, false).unwrap_err();
    assert!(
        err.contains("repository") && err.contains("--allow-in-repo"),
        "{err}"
    );
    check_out(&inside, true).unwrap();
    let elsewhere = TestDir::new("piano_not_repo");
    check_out(&elsewhere.join("grand"), false).unwrap();
}

#[test]
fn borrowed_noises_are_an_option_with_a_folder() {
    let a = parse_args(&args(&["--source", "/s", "--out", "/o"])).unwrap();
    assert!(a.borrow_noises.is_none());
    let a = parse_args(&args(&[
        "--source",
        "/s",
        "--out",
        "/o",
        "--borrow-noises",
        "/g",
    ]))
    .unwrap();
    assert_eq!(a.borrow_noises.as_deref(), Some(std::path::Path::new("/g")));
    assert!(
        parse_args(&args(&["--source", "/s", "--out", "/o", "--borrow-noises"]))
            .unwrap_err()
            .contains("--borrow-noises")
    );
}

#[test]
fn a_noise_source_is_an_option_with_a_folder() {
    let a = parse_args(&args(&["--source", "/s", "--out", "/o"])).unwrap();
    assert!(a.noise_source.is_none());
    let a = parse_args(&args(&[
        "--source",
        "/s",
        "--out",
        "/o",
        "--noise-source",
        "/k",
    ]))
    .unwrap();
    assert_eq!(a.noise_source.as_deref(), Some(std::path::Path::new("/k")));
}
