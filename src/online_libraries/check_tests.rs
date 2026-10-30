//! Test-only: the online check's verdicts.

use std::collections::BTreeMap;

use super::check::{check_script, expected, judge, CheckReport, Found, HANDLER};
use super::recipe::{all, Recipe};

fn splice() -> Recipe {
    all().into_iter().find(|r| r.id == "splice").unwrap()
}

fn found(title: &str, entries: &[(&str, Option<bool>)]) -> Found {
    Found {
        url: "https://splice.com/sounds/search/samples".into(),
        title: title.into(),
        found: entries
            .iter()
            .map(|(s, v)| (s.to_string(), *v))
            .collect::<BTreeMap<_, _>>(),
        outline: None,
    }
}

#[test]
fn a_public_page_with_every_probe_selector_is_fine() {
    let r = splice();
    let all_there: Vec<(&str, Option<bool>)> = r
        .probe
        .as_ref()
        .unwrap()
        .selectors
        .iter()
        .map(|s| (s.as_str(), Some(true)))
        .collect();
    let report = judge(&r, false, &found("Search Samples | Splice", &all_there));
    assert!(report.ok(), "{report:?}");
}

#[test]
fn a_selector_gone_from_the_page_is_named() {
    let r = splice();
    let mut entries: Vec<(&str, Option<bool>)> = r
        .probe
        .as_ref()
        .unwrap()
        .selectors
        .iter()
        .map(|s| (s.as_str(), Some(true)))
        .collect();
    entries[0].1 = Some(false);
    let report = judge(&r, false, &found("Search Samples | Splice", &entries));
    assert_eq!(
        report.missing,
        [r.probe.as_ref().unwrap().selectors[0].clone()]
    );
    assert!(!report.ok() && !report.blocked);
}

#[test]
fn a_bot_check_is_blocked_not_changed() {
    let r = splice();
    let report = judge(&r, false, &found("Just a moment...", &[]));
    assert!(report.blocked);
    assert!(!report.ok());
}

#[test]
fn a_selector_the_browser_cannot_parse_is_a_recipe_bug() {
    let r = splice();
    let report = judge(
        &r,
        false,
        &found(
            "x",
            &[(r.probe.as_ref().unwrap().selectors[0].as_str(), None)],
        ),
    );
    assert_eq!(report.bad, [r.probe.as_ref().unwrap().selectors[0].clone()]);
}

#[test]
fn signed_in_expects_ready_and_no_log_in_link() {
    let r = splice();
    assert_eq!(
        expected(&r, true),
        std::slice::from_ref(r.ready.as_ref().unwrap())
    );
    let report = judge(
        &r,
        true,
        &found(
            "Sounds",
            &[
                (r.ready.as_deref().unwrap(), Some(true)),
                (r.signed_out.as_deref().unwrap(), Some(true)),
            ],
        ),
    );
    assert_eq!(
        report.unexpected,
        std::slice::from_ref(r.signed_out.as_ref().unwrap())
    );
    assert!(report.missing.is_empty());
}

#[test]
fn a_page_that_never_answers_misses_everything() {
    let r = splice();
    let report = CheckReport::no_answer(&r, false);
    assert_eq!(report.missing, r.probe.as_ref().unwrap().selectors);
    assert_eq!(report.url, r.probe.as_ref().unwrap().url);
}

#[test]
fn the_check_script_reads_every_selector_and_posts_once() {
    let r = splice();
    let script = check_script(&r, false, false);
    for s in &r.probe.as_ref().unwrap().selectors {
        assert!(script.contains(&serde_json::to_string(s).unwrap()), "{s}");
    }
    assert!(script.contains(&format!("messageHandlers.{HANDLER}.postMessage")));
    assert!(script.contains("const outline = null;"));
    assert!(check_script(&r, false, true).contains("const outline = ("));
}
