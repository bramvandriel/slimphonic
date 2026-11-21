use super::*;

#[test]
fn the_menu_label_names_ableton_link_and_its_peers() {
    assert_eq!(
        link_view(false, 0, 0.0).menu_label,
        "Ableton Link: Disabled"
    );
    assert_eq!(
        link_view(true, 2, 0.0).menu_label,
        "Ableton Link: Enabled (2 peers)"
    );
    assert_eq!(
        link_view(true, 1, 0.0).menu_label,
        "Ableton Link: Enabled (1 peer)"
    );
    assert_eq!(
        link_view(true, 0, 0.0).menu_label,
        "Ableton Link: Enabled (no peers)"
    );
}

#[test]
fn start_stop_sync_is_offered_under_the_entry_only_while_link_is_on() {
    assert_eq!(link_view(false, 0, 0.0).start_stop_label, None);
    assert_eq!(
        link_view(true, 0, 0.0).start_stop_label,
        Some("Start Stop Sync")
    );
    assert_eq!(
        link_view(true, 3, 0.0).start_stop_label,
        Some("Start Stop Sync")
    );
}

#[test]
fn the_marker_is_the_peer_count_capped_at_nine_and_absent_while_off() {
    assert_eq!(link_view(false, 3, 0.0).marker, None);
    assert_eq!(link_view(true, 0, 0.0).marker.as_deref(), Some("0"));
    assert_eq!(link_view(true, 9, 0.0).marker.as_deref(), Some("9"));
    assert_eq!(link_view(true, 12, 0.0).marker.as_deref(), Some("9+"));
}

#[test]
fn the_tooltip_adds_the_hint_only_after_ten_seconds_alone() {
    assert_eq!(link_view(false, 0, 99.0).tooltip, None);
    let tip = |peers, secs| link_view(true, peers, secs).tooltip.unwrap();
    assert_eq!(tip(2, 0.0), "Ableton Link: Enabled, 2 peers");
    assert_eq!(tip(1, 0.0), "Ableton Link: Enabled, 1 peer");
    assert_eq!(tip(0, 9.9), "Ableton Link: Enabled, no peers");
    let hinted = tip(0, 10.0);
    assert!(hinted.starts_with("Ableton Link: Enabled, no peers\n"));
    assert!(hinted.ends_with("a firewall must allow UDP port 20808."));
    // A peer arriving drops the hint.
    assert_eq!(tip(1, 0.0), "Ableton Link: Enabled, 1 peer");
}

/// The trademark rule: displayed text says "Ableton Link", never "Link" alone.
#[test]
fn no_displayed_string_says_link_without_ableton() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for rel in ["src/app_link_sync.rs", "src/ui/link_ui.rs"] {
        let source = std::fs::read_to_string(root.join(rel)).unwrap();
        for (n, line) in crate::source_audit::production_lines(&source) {
            let code = line.trim_start();
            // A log line is not displayed text.
            if code.starts_with("//") || code.contains("eprintln!") || !code.contains('"') {
                continue;
            }
            for (at, _) in code.match_indices("Link") {
                assert!(
                    code[..at].ends_with("Ableton "),
                    "{rel}:{n}: \"Link\" without \"Ableton \": {code}"
                );
            }
        }
    }
}
