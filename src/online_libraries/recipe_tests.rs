//! Test-only: the recipes and their rules.

use super::recipe::{
    active, all, every, host_of, validate, Matches, OnlineLibrarySettings, Recipe, SignInState,
    UserLibrary,
};

fn splice() -> Recipe {
    all().into_iter().find(|r| r.id == "splice").unwrap()
}

#[test]
fn every_shipped_recipe_is_valid() {
    let recipes = all();
    assert_eq!(
        recipes.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["splice", "bandlab", "freesound", "looperman", "freepats"]
    );
    validate(&recipes).unwrap();
    assert!(recipes.iter().all(|r| r.offers.is_some()));
}

#[test]
fn a_recipes_stylesheet_and_script_come_with_it() {
    let recipes = all();
    assert!(recipes[0].compact_css.unwrap().contains("nav#global_nav"));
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
    assert!(broken(|r| r.signed_out = Some(" ".into())).contains("selector"));
    assert!(broken(|r| r.probe.as_mut().unwrap().selectors.clear()).contains("probe"));
    assert!(broken(|r| r.ready = None).contains("ready"));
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

fn user(name: &str, home: &str) -> UserLibrary {
    UserLibrary {
        name: name.into(),
        home: home.into(),
        login: None,
    }
}

#[test]
fn a_site_without_accounts_is_signed_in_once_its_page_is_there() {
    let freepats = all().into_iter().find(|r| r.id == "freepats").unwrap();
    assert!(freepats.signed_out.is_none() && freepats.login.is_none());
    let m = |ready, signed_out| Matches {
        ready,
        signed_in: false,
        signed_out,
    };
    assert_eq!(
        freepats.sign_in_state(m(true, false)),
        SignInState::SignedIn
    );
    // Without a signed-out selector nothing can say "signed out".
    assert_eq!(freepats.sign_in_state(m(true, true)), SignInState::SignedIn);
    assert!(freepats.watches_sign_in());
}

#[test]
fn hidden_libraries_are_not_active_and_one_always_is() {
    let mut settings = OnlineLibrarySettings::default();
    assert_eq!(active(&settings).len(), all().len());
    settings.hidden = vec!["splice".into(), "bandlab".into()];
    let ids: Vec<String> = active(&settings).into_iter().map(|r| r.id).collect();
    assert_eq!(ids, ["freesound", "looperman", "freepats"]);
    settings.hidden = all().into_iter().map(|r| r.id).collect();
    let left = active(&settings);
    assert_eq!(left.len(), 1, "never none: the window must stay reachable");
    assert_eq!(left[0].id, "splice");
}

#[test]
fn a_library_the_user_added_is_a_recipe_without_selectors() {
    let mut settings = OnlineLibrarySettings::default();
    settings.added.push(UserLibrary {
        name: "My Loops".into(),
        home: "https://www.example.com/loops".into(),
        login: Some("https://www.example.com/login".into()),
    });
    let added = every(&settings).pop().unwrap();
    assert_eq!(added.id, "user-my-loops");
    assert_eq!(added.hosts, ["example.com"]);
    assert!(added.user_added && !added.watches_sign_in() && added.probe.is_none());
    assert!(added.owns("https://cdn.example.com/x.wav"));
    assert_eq!(
        added.login.as_deref(),
        Some("https://www.example.com/login")
    );
}

#[test]
fn adding_a_library_checks_name_and_pages() {
    let existing = all();
    let ok = user(
        "Bedroom Producers",
        "https://bedroomproducersblog.com/free-samples/",
    );
    ok.check(&existing).unwrap();
    assert!(user("", "https://a.com/")
        .check(&existing)
        .unwrap_err()
        .contains("name"));
    assert!(user("a/b", "https://a.com/")
        .check(&existing)
        .unwrap_err()
        .contains("folder"));
    assert!(user(".x", "https://a.com/")
        .check(&existing)
        .unwrap_err()
        .contains("folder"));
    assert!(user("SPLICE", "https://a.com/")
        .check(&existing)
        .unwrap_err()
        .contains("already"));
    assert!(user("Mine", "http://a.com/")
        .check(&existing)
        .unwrap_err()
        .contains("https"));
    assert!(user("Mine", "https:///")
        .check(&existing)
        .unwrap_err()
        .contains("https"));
    let mut bad_login = user("Mine", "https://a.com/");
    bad_login.login = Some("ftp://a.com".into());
    assert!(bad_login.check(&existing).unwrap_err().contains("login"));
    let long = "x".repeat(41);
    assert!(user(&long, "https://a.com/").check(&existing).is_err());
}

#[test]
fn the_settings_round_trip_and_default_when_absent() {
    let mut settings = OnlineLibrarySettings::default();
    settings.hidden.push("looperman".into());
    settings.added.push(user("Mine", "https://a.com/"));
    let json = serde_json::to_string(&settings).unwrap();
    assert_eq!(
        serde_json::from_str::<OnlineLibrarySettings>(&json).unwrap(),
        settings
    );
    assert_eq!(
        serde_json::from_str::<OnlineLibrarySettings>("{}").unwrap(),
        OnlineLibrarySettings::default()
    );
}
