use super::status_line::*;

#[test]
fn an_info_notice_fades_after_its_time_and_an_error_stays() {
    let mut line = StatusLine::default();
    line.tick(10.0);
    line.info("Saved");
    let info = line.notice().unwrap().clone();
    line.tick(10.0 + INFO_SECS - FADE_SECS / 2.0);
    let half = line.opacity(&info);
    assert!(half > 0.0 && half < 1.0, "fading, got {half}");
    line.tick(10.0 + INFO_SECS + 0.1);
    assert_eq!(line.text(), None);

    line.tick(20.0);
    line.error("Save failed");
    line.tick(2000.0);
    assert_eq!(line.text(), Some("Save failed"));
    line.warn("Plugin lost");
    line.tick(4000.0);
    assert_eq!(line.notice().unwrap().severity, Severity::Warn);
}

#[test]
fn a_notice_posted_later_replaces_the_earlier_one_and_restarts_its_time() {
    let mut line = StatusLine::default();
    line.tick(1.0);
    line.info("first");
    line.tick(4.0);
    line.info("second");
    line.tick(6.0);
    assert_eq!(line.text(), Some("second"));
}

#[test]
fn a_warning_is_not_hidden_by_a_newer_info_within_the_hold() {
    let mut line = StatusLine::default();
    line.tick(10.0);
    line.warn("Plugin lost");
    line.tick(10.0 + HOLD_SECS / 2.0);
    line.info("Undo");
    assert_eq!(line.text(), Some("Plugin lost"));
    line.tick(10.0 + HOLD_SECS + 0.1);
    line.info("Undo");
    assert_eq!(line.text(), Some("Undo"));
    line.tick(10.0 + HOLD_SECS + 0.2);
    line.warn("Again");
    line.error("Worse");
    assert_eq!(
        line.text(),
        Some("Worse"),
        "a more severe one goes through at once"
    );
}

#[test]
fn the_same_notice_twice_shows_once() {
    let mut line = StatusLine::default();
    line.tick(1.0);
    line.info("Saved");
    line.tick(3.0);
    line.info("Saved");
    line.tick(1.0 + INFO_SECS + 0.1);
    assert_eq!(line.text(), Some("Saved"), "the repeat restarted its time");
    line.tick(3.0 + INFO_SECS + 0.1);
    assert_eq!(line.text(), None, "and it is still one notice");
}

#[test]
fn a_repeating_source_posts_at_most_once_per_interval() {
    let mut line = StatusLine::default();
    line.tick(1.0);
    line.post_limited("src", 2.0, Severity::Warn, "one".into());
    line.tick(2.0);
    line.post_limited("src", 2.0, Severity::Warn, "two".into());
    assert_eq!(line.text(), Some("one"), "too soon");
    line.post_limited("src", 2.0, Severity::Error, "worse".into());
    assert_eq!(line.text(), Some("worse"), "a worse one is not limited");
    line.post_limited("other", 2.0, Severity::Error, "elsewhere".into());
    assert_eq!(
        line.text(),
        Some("elsewhere"),
        "another source has its own clock"
    );
    line.tick(4.1);
    line.post_limited("src", 2.0, Severity::Warn, "two".into());
    assert_eq!(line.text(), Some("two"), "a gap later it posts again");
}

#[test]
fn an_offer_does_not_fade_and_a_newer_notice_replaces_it_under_the_one_rule() {
    let mut line = StatusLine::default();
    line.tick(10.0);
    line.offer("Recorded at 130".into(), StatusAction::AdoptTempo(130.0));
    line.tick(10.0 + INFO_SECS * 10.0);
    let shown = line.notice().expect("an offer stays").clone();
    assert_eq!(line.opacity(&shown), 1.0);

    line.info("Saved");
    assert_eq!(line.text(), Some("Saved"), "an Info replaces an Info offer");
    assert_eq!(line.notice().unwrap().action, None);

    line.offer("Recorded at 130".into(), StatusAction::AdoptTempo(130.0));
    line.error("Save failed");
    assert_eq!(line.notice().unwrap().severity, Severity::Error);
    line.clear();
    assert_eq!(line.notice(), None, "acting clears it");
}

#[test]
fn the_same_offer_again_only_restarts_its_time() {
    let mut line = StatusLine::default();
    line.tick(1.0);
    line.offer("Recorded at 130".into(), StatusAction::AdoptTempo(130.0));
    line.tick(3.0);
    line.offer("Recorded at 130".into(), StatusAction::AdoptTempo(130.0));
    assert_eq!(line.notice().unwrap().posted, 3.0);
    line.offer("Recorded at 130".into(), StatusAction::AdoptTempo(131.0));
    assert_eq!(
        line.notice().unwrap().action,
        Some(StatusAction::AdoptTempo(131.0)),
        "another action is another notice"
    );
}

#[test]
fn a_pinned_notice_stays_through_every_other_post_and_the_timeout() {
    let mut line = StatusLine::default();
    line.tick(1.0);
    line.pin("a", Severity::Info, "read-only".into(), None);
    for post in [StatusLine::info, StatusLine::warn, StatusLine::error] {
        post(&mut line, "passing");
        line.tick(100.0);
        assert_eq!(line.pinned().count(), 1);
    }
    line.clear();
    line.set(Severity::Warn, None);
    line.info("late");
    line.tick(200.0);
    assert_eq!(line.pinned().count(), 1, "no timeout");

    line.pin("a", Severity::Info, "checking".into(), None);
    line.pin("b", Severity::Warn, "other".into(), None);
    let texts: Vec<_> = line.pinned().map(|(k, n)| (k, n.text.as_str())).collect();
    assert_eq!(
        texts,
        [("a", "checking"), ("b", "other")],
        "in place, in order"
    );
    line.unpin("a");
    assert_eq!(line.pinned().map(|(k, _)| k).collect::<Vec<_>>(), ["b"]);
}

#[test]
fn a_dismissed_pinned_notice_returns_only_with_other_text() {
    let mut line = StatusLine::default();
    line.pin("a", Severity::Info, "read-only".into(), None);
    line.dismiss("a");
    line.pin("a", Severity::Info, "read-only".into(), None);
    assert_eq!(line.pinned().count(), 0);
    line.pin("a", Severity::Info, "read-only elsewhere".into(), None);
    assert_eq!(line.pinned().count(), 1);
    // Back at the dismissed text: the newer one is out of date and goes too.
    line.pin("a", Severity::Info, "read-only".into(), None);
    assert_eq!(line.pinned().count(), 0);
    // Another key's dismissal does not bring this one back.
    line.pin("b", Severity::Info, "held".into(), None);
    line.dismiss("b");
    line.pin("a", Severity::Info, "read-only".into(), None);
    assert_eq!(line.pinned().count(), 0);
}
