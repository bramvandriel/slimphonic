//! Test-only: what the web view does after each input, as the action lists of `Tabs`.

use std::path::Path;

use test_tmp::TestDir;

use super::downloads::Downloads;
use super::protocol::{Event, MAX_PAGE_TEXT_BYTES};
use super::recipe::{all, Recipe, SignInState};
use super::sign_in::Report;
use super::tabs::{Action, PageFacts, Tabs, TimerKind, PRELOAD_CAP_MS, PROGRESS_STEP_BYTES};

const HOME: &str = "https://splice.com/sounds/search/samples";
const LOGIN: &str = "https://splice.com/accounts/sign-in";

/// `count` tabs with Splice's recipe, called "s0", "s1" and so on.
fn tabs(count: usize, root: &Path) -> Tabs {
    let splice = all().into_iter().find(|r| r.id == "splice").unwrap();
    let recipe = |i| Recipe {
        id: format!("s{i}"),
        name: format!("Site {i}"),
        ..splice.clone()
    };
    let downloads = Downloads::with_today(root.into(), || "2026-12-25".into());
    Tabs::new((0..count).map(recipe).collect(), downloads)
}

/// The actions in short, for the tables: a page's event is "page s0".
fn short(actions: &[Action]) -> Vec<String> {
    let line = |action: &Action| match action {
        Action::Make { tab, url } => {
            assert_eq!(url, HOME);
            format!("make {tab}")
        }
        Action::Raise(tab) => format!("raise {tab}"),
        Action::Timer { kind, ms, .. } => format!("{kind:?} {ms}"),
        Action::Emit(Event::Page(page)) => format!("page {}", page.site),
        other => format!("{other:?}"),
    };
    actions.iter().map(line).collect()
}

fn timer_gen(actions: &[Action], wanted: TimerKind) -> usize {
    let gen = |action: &Action| match action {
        Action::Timer { kind, gen, .. } if *kind == wanted => Some(*gen),
        _ => None,
    };
    actions.iter().find_map(gen).expect("a timer of that kind")
}

fn finish(tabs: &mut Tabs, tab: usize, now: f64) -> Vec<Action> {
    tabs.load_finished(tab, PageFacts::default(), now)
}

#[test]
fn a_tab_is_made_on_its_first_show_and_only_raised_after() {
    let dir = TestDir::new("tabs_show");
    let mut tabs = tabs(3, &dir);
    let steps: [(&str, &[&str], Option<usize>); 4] = [
        ("s0", &["make 0", "raise 0"], Some(0)),
        ("s2", &["make 2", "raise 2"], Some(2)),
        ("s0", &["raise 0"], Some(0)),
        ("nowhere", &[], Some(0)),
    ];
    for (site, expected, visible) in steps {
        assert_eq!(short(&tabs.show(site, 0.0)), expected, "{site}");
        assert_eq!(tabs.visible(), visible);
    }
}

#[test]
fn the_nearest_tabs_load_one_after_the_other_and_at_most_two_wait_unseen() {
    let dir = TestDir::new("tabs_preload");
    let mut tabs = tabs(5, &dir);
    let (used, cap) = ("Used 5000", format!("PreloadCap {PRELOAD_CAP_MS}"));
    let cap = cap.as_str();
    tabs.show("s0", 0.0);
    assert_eq!(
        short(&finish(&mut tabs, 0, 0.0)),
        ["page s0", used, "make 1", cap]
    );
    assert_eq!(
        short(&finish(&mut tabs, 1, 0.0)),
        ["page s1", "make 2", cap]
    );
    assert_eq!(short(&finish(&mut tabs, 2, 0.0)), ["page s2"]);
    // Two are waiting, so the unmade neighbour 3 does not load behind 4.
    tabs.show("s4", 0.0);
    assert_eq!(short(&finish(&mut tabs, 4, 0.0)), ["page s4", used]);
    // Looking at one of them makes room for another.
    assert_eq!(short(&tabs.show("s1", 0.0)), ["raise 1", used]);
    assert_eq!(
        short(&tabs.show("s4", 0.0)),
        ["raise 4", used, "make 3", cap]
    );
}

#[test]
fn a_preloading_tab_put_on_show_starts_the_next_preload_and_its_own_clock_when_it_finishes() {
    let dir = TestDir::new("tabs_shown_preload");
    let mut tabs = tabs(3, &dir);
    tabs.show("s0", 0.0);
    finish(&mut tabs, 0, 0.0);
    assert_eq!(short(&tabs.show("s1", 0.0)), ["raise 1"]);
    assert_eq!(
        short(&finish(&mut tabs, 1, 0.0)),
        ["page s1", "make 2", "PreloadCap 20000", "Used 5000"]
    );
}

#[test]
fn a_queued_tab_the_user_opened_meanwhile_is_not_made_again() {
    let dir = TestDir::new("tabs_shown_queued");
    let mut tabs = tabs(3, &dir);
    tabs.show("s0", 0.0);
    finish(&mut tabs, 0, 0.0);
    assert_eq!(short(&tabs.show("s2", 0.0)), ["make 2", "raise 2"]);
    assert_eq!(short(&finish(&mut tabs, 1, 0.0)), ["page s1"]);
}

#[test]
fn a_preload_that_takes_too_long_lets_the_next_one_start_once() {
    let dir = TestDir::new("tabs_cap");
    let mut tabs = tabs(5, &dir);
    tabs.show("s0", 0.0);
    let old = timer_gen(&finish(&mut tabs, 0, 0.0), TimerKind::PreloadCap);
    let next = tabs.timer(TimerKind::PreloadCap, old, 20.0);
    assert_eq!(short(&next)[0], "make 2");
    let gen = timer_gen(&next, TimerKind::PreloadCap);
    // The old timer is stale: tab 2 still loads, so nothing starts behind tab 4 although
    // looking at tab 1 made room.
    assert_eq!(tabs.timer(TimerKind::PreloadCap, old, 20.0), []);
    tabs.show("s1", 20.0);
    tabs.show("s4", 20.0);
    assert_eq!(short(&finish(&mut tabs, 4, 20.0)), ["page s4", "Used 5000"]);
    // Its own timer ends tab 2's turn, and the next trigger preloads again.
    assert_eq!(tabs.timer(TimerKind::PreloadCap, gen, 40.0), []);
    assert_eq!(short(&finish(&mut tabs, 4, 40.0))[2], "make 3");
}

/// A used tab takes one of the two preload places of the tab shown next, so behind tab 6 only
/// tab 5 loads; with tab 0 not counted as used, tab 4 follows it.
#[test]
fn a_tab_counts_as_used_after_five_seconds_unless_its_timer_is_stale() {
    let cases = [
        ("on time", 5.0, false, true),
        ("too early", 4.9, false, false),
        ("the page loaded again meanwhile", 5.0, true, false),
    ];
    for (case, now, reloaded, is_used) in cases {
        let dir = TestDir::new("tabs_used");
        let mut tabs = tabs(7, &dir);
        tabs.show("s0", 0.0);
        let gen = timer_gen(&finish(&mut tabs, 0, 0.0), TimerKind::Used);
        if reloaded {
            tabs.load_started(0);
            finish(&mut tabs, 0, 0.0);
        }
        assert_eq!(tabs.timer(TimerKind::Used, gen, now), []);
        finish(&mut tabs, 1, 0.0);
        finish(&mut tabs, 2, 0.0);
        // Both preloaded tabs are looked at while they load again, which preloads nothing.
        for (tab, site) in [(1, "s1"), (2, "s2")] {
            tabs.load_started(tab);
            tabs.show(site, 10.0);
        }
        tabs.show("s6", 10.0);
        assert_eq!(short(&finish(&mut tabs, 6, 10.0))[2], "make 5", "{case}");
        let after = short(&finish(&mut tabs, 5, 10.0));
        assert_eq!(after.len() == 1, is_used, "{case}: {after:?}");
    }
}

#[test]
fn a_sign_in_report_becomes_the_compact_view_then_the_steps_then_the_page() {
    let dir = TestDir::new("tabs_sign_in");
    let mut tabs = tabs(1, &dir);
    let report = |url: &str, ready, signed_out, timed_out| Report {
        url: url.into(),
        ready,
        signed_in: false,
        signed_out,
        timed_out,
    };
    let load = |url: &str| Action::Load {
        tab: 0,
        url: url.into(),
    };
    let compact = |on| Action::Compact { tab: 0, on };
    let page = Action::Report(0);
    let packs = "https://splice.com/sounds/packs";
    let mismatch = Action::Emit(Event::RecipeMismatch {
        site: "s0".into(),
        url: HOME.into(),
        missing: vec![
            "[data-qa=\"asset-list\"]".into(),
            "[data-qa=\"navbar-sign-in\"]".into(),
        ],
    });
    let (signed_in, signed_out) = (Some(SignInState::SignedIn), Some(SignInState::SignedOut));
    let steps = [
        (
            report(HOME, true, true, false),
            vec![load(LOGIN), page.clone()],
            signed_out,
        ),
        (
            report(packs, true, false, false),
            vec![compact(true), load(HOME), page.clone()],
            signed_in,
        ),
        (
            report(HOME, true, false, false),
            vec![page.clone()],
            signed_in,
        ),
        (
            report(LOGIN, false, false, false),
            vec![compact(false), page.clone()],
            None,
        ),
        (
            report(HOME, false, false, true),
            vec![mismatch, page],
            Some(SignInState::Unknown),
        ),
    ];
    for (report, expected, state) in steps {
        assert_eq!(tabs.report(0, &report), expected, "{report:?}");
        let Event::Page(page) = tabs.page(0, PageFacts::default()) else {
            panic!("a page event");
        };
        assert_eq!(page.signed_in, state);
        assert_eq!(page.compact, state == signed_in);
    }
}

#[test]
fn a_pages_long_address_and_title_are_cut_before_they_are_sent() {
    let dir = TestDir::new("tabs_page");
    let facts = PageFacts {
        url: "u".repeat(5000),
        title: "t".repeat(5000),
        can_back: true,
        can_forward: false,
    };
    let Event::Page(page) = tabs(1, &dir).page(0, facts) else {
        panic!("a page event");
    };
    assert_eq!(
        (page.url.len(), page.title.len()),
        (MAX_PAGE_TEXT_BYTES, MAX_PAGE_TEXT_BYTES)
    );
    assert_eq!((page.can_back, page.can_forward), (true, false));
}

#[test]
fn a_crash_names_its_site() {
    let dir = TestDir::new("tabs_crash");
    let crashed = Event::PageCrashed {
        site: "s1".into(),
        reason: "it crashed".into(),
    };
    assert_eq!(
        tabs(2, &dir).crashed(1, "it crashed"),
        [Action::Emit(crashed)]
    );
}

fn failed(site: &str, name: &str, error: &str) -> Action {
    Action::Emit(Event::DownloadFailed {
        site: site.into(),
        name: name.into(),
        error: error.into(),
    })
}

fn active(count: u32) -> Action {
    Action::Emit(Event::DownloadsActive(count))
}

#[test]
fn a_download_is_announced_reports_its_growth_and_ends_once() {
    let dir = TestDir::new("tabs_downloads");
    let mut tabs = tabs(1, &dir);
    let started = |site: &str, name: &str| {
        Action::Emit(Event::DownloadStarted {
            site: site.into(),
            name: name.into(),
            url: format!("https://x/{name}"),
        })
    };
    let progress = |site: &str, name: &str, received, total| {
        vec![Action::Emit(Event::DownloadProgress {
            site: site.into(),
            name: name.into(),
            received,
            total,
        })]
    };
    let (kick, kick_path, actions) = tabs
        .download_starting(Some(0), "Kick.wav", "https://x/Kick.wav")
        .unwrap();
    assert_eq!(actions, [started("s0", "Kick.wav"), active(1)]);
    let (pad, _, actions) = tabs
        .download_starting(None, "Pad.wav", "https://x/Pad.wav")
        .unwrap();
    assert_eq!(actions, [started("other", "Pad.wav"), active(2)]);

    // A line per whole percent, or per step of bytes while the size is unknown.
    let step = PROGRESS_STEP_BYTES;
    let known = Some(1000);
    for (id, received, total, expected) in [
        (kick, 9, known, vec![]),
        (kick, 10, known, progress("s0", "Kick.wav", 10, known)),
        (kick, 19, known, vec![]),
        (kick, 2000, known, progress("s0", "Kick.wav", 2000, known)),
        (pad, step - 1, None, vec![]),
        (pad, step, None, progress("other", "Pad.wav", step, None)),
        (pad, step + 1, None, vec![]),
    ] {
        assert_eq!(tabs.progress(id, received, total), expected, "{received}");
    }

    std::fs::write(&kick_path, b"RIFF").unwrap();
    let path = dir.join("Site 0").join("2026-12-25").join("Kick.wav");
    let downloaded = Action::Emit(Event::Downloaded {
        site: "s0".into(),
        name: "Kick.wav".into(),
        path: path.to_string_lossy().into_owned(),
    });
    assert_eq!(tabs.finished(kick), [downloaded, active(1)]);
    assert!(path.exists());
    assert_eq!(
        tabs.failed(pad, &"e".repeat(600)),
        [failed("other", "Pad.wav", &"e".repeat(500)), active(0)]
    );
    for id in [kick, pad] {
        assert_eq!(tabs.progress(id, 1 << 30, None), []);
        assert_eq!(tabs.failed(id, "again"), []);
        assert_eq!(tabs.finished(id), []);
    }
}

#[test]
fn a_download_without_a_progress_event_still_arrives() {
    let dir = TestDir::new("tabs_no_progress");
    let mut tabs = tabs(1, &dir);
    let project = dir.join("project");
    tabs.download_into(Some(project.clone()));
    let (id, path, _) = tabs.download_starting(Some(0), "Hat.wav", "").unwrap();
    std::fs::write(path, b"RIFF").unwrap();
    assert_eq!(tabs.finished(id).len(), 2);
    assert!(project.join("Hat.wav").exists());
}

#[test]
fn a_download_that_cannot_be_placed_says_so() {
    let dir = TestDir::new("tabs_unplaced");
    let mut no_file = tabs(1, &dir);
    let (id, _, _) = no_file.download_starting(Some(0), "Gone.wav", "").unwrap();
    let actions = no_file.finished(id);
    let [Action::Emit(Event::DownloadFailed { error, .. }), last] = actions.as_slice() else {
        panic!("{actions:?}");
    };
    assert!(error.contains("Gone.wav"), "{error}");
    assert_eq!(*last, active(0));

    let mut no_folder = tabs(1, &dir.file("a file", b""));
    assert_eq!(
        no_folder.download_starting(Some(0), "Kick.wav", ""),
        Err(vec![failed(
            "s0",
            "Kick.wav",
            "cannot create the download folder"
        )])
    );
}
