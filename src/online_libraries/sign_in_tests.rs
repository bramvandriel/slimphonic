//! Test-only: the sign-in state machine and the watcher script.

use super::recipe::{all, Recipe, SignInState};
use super::sign_in::{watch_script, Report, Step, TabSignIn, HANDLER};

fn splice() -> Recipe {
    all().into_iter().find(|r| r.id == "splice").unwrap()
}

fn report(url: &str, ready: bool, signed_out: bool, timed_out: bool) -> Report {
    Report {
        url: url.into(),
        ready,
        signed_in: false,
        signed_out,
        timed_out,
    }
}

const SEARCH: &str = "https://splice.com/sounds/search/samples";
const LOGIN: &str = "https://splice.com/accounts/sign-in";

#[test]
fn a_signed_out_search_page_sends_the_tab_to_login_once() {
    let r = splice();
    let mut tab = TabSignIn::default();
    assert_eq!(
        tab.on_report(&r, &report(SEARCH, true, true, false)),
        [Step::Load(LOGIN.into())]
    );
    assert_eq!(tab.state, Some(SignInState::SignedOut));
    assert!(!tab.compact());
    // Back on the search page still signed out (the user went back): no second redirect.
    assert!(tab
        .on_report(&r, &report(SEARCH, true, true, false))
        .is_empty());
}

#[test]
fn redirect_to_login_once_per_tab() {
    let r = splice();
    let mut tab = TabSignIn::default();
    let first = tab.on_report(&r, &report(SEARCH, true, true, false));
    let second = tab.on_report(&r, &report(&format!("{SEARCH}?q=kick"), true, true, false));
    assert_eq!((first.len(), second.len()), (1, 0));
}

#[test]
fn login_page_matching_signed_out_does_not_reload() {
    let r = splice();
    let mut tab = TabSignIn::default();
    // The login page is not a check_on page: no state, no step, however it looks.
    assert!(tab
        .on_report(&r, &report(LOGIN, false, true, false))
        .is_empty());
    assert_eq!(tab.state, None);
}

#[test]
fn foreign_host_page_emits_no_mismatch() {
    let r = splice();
    let mut tab = TabSignIn::default();
    let steps = tab.on_report(
        &r,
        &report("https://appleid.apple.com/auth", false, false, true),
    );
    assert!(steps.is_empty());
    assert_eq!(tab.state, None);
}

#[test]
fn signing_in_brings_the_tab_home_once_and_turns_compact_on() {
    let r = splice();
    let mut tab = TabSignIn::default();
    tab.on_report(&r, &report(SEARCH, true, true, false));
    // The site returns the user to another sounds page after signing in.
    let packs = "https://splice.com/sounds/packs";
    assert_eq!(
        tab.on_report(&r, &report(packs, true, false, false)),
        [Step::Load(r.home.clone())]
    );
    assert!(tab.compact());
    assert!(tab
        .on_report(&r, &report(packs, true, false, false))
        .is_empty());
}

#[test]
fn already_signed_in_stays_where_it_is() {
    let r = splice();
    let mut tab = TabSignIn::default();
    assert!(tab
        .on_report(
            &r,
            &report("https://splice.com/sounds/packs", true, false, false)
        )
        .is_empty());
    assert_eq!(tab.state, Some(SignInState::SignedIn));
}

#[test]
fn a_page_that_shows_nothing_known_by_the_deadline_is_a_mismatch() {
    let r = splice();
    let mut tab = TabSignIn::default();
    assert!(tab
        .on_report(&r, &report(SEARCH, false, false, false))
        .is_empty());
    assert_eq!(
        tab.on_report(&r, &report(SEARCH, false, false, true)),
        [Step::Mismatch(vec![
            r.ready.clone().unwrap(),
            r.signed_out.clone().unwrap()
        ])]
    );
    assert!(!tab.compact(), "a changed page shows the full site");
}

#[test]
fn the_bars_toggle_wins_over_the_state() {
    let r = splice();
    let mut tab = TabSignIn::default();
    tab.on_report(
        &r,
        &report("https://splice.com/sounds/packs", true, false, false),
    );
    tab.manual_compact = Some(false);
    assert!(!tab.compact());
    tab.on_report(
        &r,
        &report("https://splice.com/sounds/packs", true, false, false),
    );
    assert!(!tab.compact());
}

#[test]
fn the_watcher_carries_the_recipes_selectors_and_posts_to_the_handler() {
    let script = watch_script(&splice());
    assert!(script.contains(r#""signed_out":"[data-qa=\"navbar-sign-in\"]""#));
    assert!(script.contains(r#""signed_in":null"#));
    assert!(script.contains(&format!("messageHandlers.{HANDLER}.postMessage")));
}

#[test]
fn a_watcher_message_parses_as_a_report() {
    let json = r#"{"url":"https://splice.com/x","ready":true,"signed_in":false,"signed_out":false,"timed_out":false}"#;
    let parsed: Report = serde_json::from_str(json).unwrap();
    assert!(parsed.ready && !parsed.timed_out);
}
