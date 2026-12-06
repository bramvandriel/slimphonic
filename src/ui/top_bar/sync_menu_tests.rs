use super::submenu_just_opened;

#[test]
fn the_port_list_refreshes_only_when_a_submenu_opens() {
    assert!(submenu_just_opened(None, 10), "first open");
    assert!(!submenu_just_opened(Some(10), 11), "still open");
    assert!(!submenu_just_opened(Some(11), 11), "drawn twice in a frame");
    assert!(submenu_just_opened(Some(10), 40), "closed, then reopened");
}
