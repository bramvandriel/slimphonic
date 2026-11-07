//! Test-only: where the catalogue exists.

use crate::platform::os::Os;

use super::available_on;

#[test]
fn the_catalogue_is_available_on_linux_only() {
    assert!(available_on(Os::Linux));
    assert!(!available_on(Os::Windows));
    assert!(!available_on(Os::MacOs));
}
