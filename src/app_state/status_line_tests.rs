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
