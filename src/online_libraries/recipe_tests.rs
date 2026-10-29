//! Test-only: the recipes and their rules.

use super::recipe::{all, host_of, validate, Matches, Recipe, SignInState};

fn splice() -> Recipe {
    all().into_iter().find(|r| r.id == "splice").unwrap()
}

#[test]
fn every_shipped_recipe_is_valid() {
    let recipes = all();
    assert_eq!(
        recipes.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["splice", "bandlab", "freesound"]
    );
    validate(&recipes).unwrap();
}

#[test]
fn a_recipes_stylesheet_and_script_come_with_it() {
    let recipes = all();
    assert!(recipes[0]
        .compact_css
        .unwrap()
        .contains("header.global-nav"));
    assert!(recipes[1].fixups_js.unwrap().contains("scrollTop"));
    assert!(recipes[2].compact_css.is_none() && recipes[2].fixups_js.is_none());
}

#[test]
fn validate_names_each_broken_rule() {
    let broken = |edit: fn(&mut Recipe)| {
        let mut r = splice();
        edit(&mut r);
        validate(&[r]).unwrap_err()
    };
    assert!(broken(|r| r.id = "Splice".into()).contains("id"));
    assert!(broken(|r| r.name = "../x".into()).contains("name"));
    assert!(broken(|r| r.hosts = vec![]).contains("hosts"));
    assert!(broken(|r| r.hosts = vec!["https://splice.com".into()]).contains("hosts"));
    assert!(broken(|r| r.home = "http://splice.com/sounds".into()).contains("https"));
    assert!(broken(|r| r.login = Some("https://evil.example/login".into())).contains("hosts"));
    assert!(broken(|r| r.signed_out = " ".into()).contains("selector"));
    assert!(broken(|r| r.probe.selectors.clear()).contains("probe"));
    let twice = [splice(), splice()];
    assert!(validate(&twice).unwrap_err().contains("twice"));
}

#[test]
fn a_recipe_with_an_unknown_field_does_not_parse() {
    let json = include_str!("sites/splice.json").replace("\"id\"", "\"surprise\": 1, \"id\"");
    assert!(serde_json::from_str::<Recipe>(&json).is_err());
}

#[test]
fn hosts_and_subdomains_belong_to_their_site() {
    let recipes = all();
    let id = |url| recipes.iter().find(|r| r.owns(url)).map(|r| r.id.as_str());
    assert_eq!(id("https://splice.com/sounds"), Some("splice"));
    assert_eq!(id("https://auth.splice.com/x"), Some("splice"));
    assert_eq!(id("https://www.bandlab.com/sounds/home"), Some("bandlab"));
    assert_eq!(id("https://freesound.org/people/x"), Some("freesound"));
    assert_eq!(id("https://notsplice.com/"), None);
    assert_eq!(id("https://splice.com.evil.example/"), None);
    assert_eq!(id("https://user@splice.com:443/sounds"), Some("splice"));
    assert_eq!(id("file:///etc/passwd"), None);
    assert_eq!(host_of("https://SPLICE.com/a"), Some("splice.com".into()));
    assert_eq!(host_of("https:///nohost"), None);
}

#[test]
fn signed_out_wins_and_ready_means_signed_in_without_a_signed_in_selector() {
    let r = splice();
    let state = |ready, signed_in, signed_out| {
        r.sign_in_state(Matches {
            ready,
            signed_in,
            signed_out,
        })
    };
    assert_eq!(state(true, false, true), SignInState::SignedOut);
    assert_eq!(state(true, false, false), SignInState::SignedIn);
    assert_eq!(state(false, false, false), SignInState::Unknown);
    let mut with_marker = splice();
    with_marker.signed_in = Some(".avatar".into());
    let m = |ready, signed_in| Matches {
        ready,
        signed_in,
        signed_out: false,
    };
    assert_eq!(
        with_marker.sign_in_state(m(true, false)),
        SignInState::Unknown
    );
    assert_eq!(
        with_marker.sign_in_state(m(false, true)),
        SignInState::SignedIn
    );
}

#[test]
fn sign_in_is_judged_only_on_check_on_pages() {
    let r = splice();
    assert!(r.checks_sign_in_on("https://splice.com/sounds/search/samples"));
    assert!(!r.checks_sign_in_on("https://splice.com/accounts/sign-in"));
    assert!(!r.checks_sign_in_on("https://accounts.google.com/x"));
    let mut home_only = splice();
    home_only.check_on.clear();
    assert!(home_only.checks_sign_in_on("https://splice.com/sounds/search/samples?q=kick"));
    assert!(!home_only.checks_sign_in_on("https://splice.com/sounds/packs"));
}

#[test]
fn login_page_matching_signed_out_does_not_reload() {
    let mut r = splice();
    assert_eq!(
        r.redirects_to_login_from("https://splice.com/sounds/search/samples"),
        Some("https://splice.com/accounts/sign-in")
    );
    // A login page under a check_on prefix still never redirects to itself.
    r.login = Some("https://splice.com/sounds/sign-in".into());
    assert_eq!(
        r.redirects_to_login_from("https://splice.com/sounds/sign-in?next=x"),
        None
    );
    assert_eq!(
        r.redirects_to_login_from("https://accounts.google.com/"),
        None
    );
    r.login = None;
    assert_eq!(
        r.redirects_to_login_from("https://splice.com/sounds/search/samples"),
        None
    );
}
