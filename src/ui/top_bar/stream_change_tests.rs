use super::*;

#[test]
fn the_audio_popup_refuses_a_stream_change_only_while_a_take_runs() {
    assert_eq!(stream_change_blocked_reason(false, true), None);
    assert_eq!(
        stream_change_blocked_reason(true, true),
        Some("Stop recording first.")
    );
}

#[test]
fn buffer_label_in_each_state() {
    assert_eq!(
        buffer_label(Some(128), Some(1024)),
        "requested 128 / running 1024"
    );
    assert_eq!(buffer_label(Some(512), Some(512)), "512");
    assert_eq!(buffer_label(Some(512), None), "512");
    assert_eq!(buffer_label(None, Some(1024)), "1024 (Default)");
    assert_eq!(buffer_label(None, None), "Default");
}

#[test]
fn the_default_status_line_needs_an_active_force() {
    assert_eq!(applied_buffer_status(None, false), None);
    assert!(applied_buffer_status(None, true).is_some_and(|s| s.contains("reopens")));
}

#[test]
fn a_no_rebuild_buffer_change_is_allowed_during_a_take() {
    assert_eq!(stream_change_blocked_reason(true, false), None);
    assert!(applied_buffer_status(Some(256), false).is_some_and(|s| s.contains("every app")));
    assert!(applied_buffer_status(None, true).is_some_and(|s| s.contains("reopens")));
    assert_eq!(applied_buffer_status(None, false), None);
}

#[test]
fn the_backend_row_offers_retry_only_on_a_fallback_under_auto() {
    use crate::audio_backend::auto::BackendPolicy;
    let cpal = crate::audio_backend::cpal::CpalBackend::NAME;
    let jack = crate::audio_backend::BackendId::Jack.name();
    let on_preferred = backend_row_state(BackendPolicy::Auto, jack, false, jack);
    assert_eq!(on_preferred.label, "Auto (running JACK)");
    assert!(!on_preferred.retry_shown && !on_preferred.read_only);
    let fallen = backend_row_state(BackendPolicy::Auto, cpal, false, jack);
    let api = crate::audio_backend::BackendId::Cpal.label();
    assert_eq!(fallen.label, format!("Auto (running {api})"));
    assert!(fallen.retry_shown);
    let pinned = backend_row_state(BackendPolicy::Only(jack), cpal, false, jack);
    assert_eq!(pinned.label, "JACK");
    assert!(!pinned.retry_shown, "a pinned choice never falls back");
    let forced = backend_row_state(BackendPolicy::Only(jack), jack, true, jack);
    assert!(forced.read_only && !forced.retry_shown);
    assert!(backend_row_state(BackendPolicy::Auto, cpal, true, jack).read_only);
}
