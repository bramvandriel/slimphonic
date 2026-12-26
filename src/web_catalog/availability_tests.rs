//! Test-only: which catalogue each system has.

use crate::load_safety::LoadWarnings;
use crate::platform::os::Os;

use super::{available_on, catalogue_on, manifest::Catalog};

#[test]
fn each_system_has_its_own_builds_and_file_and_macos_has_none() {
    for (os, expected) in [
        (Os::Linux, Some(("linux-x86_64", "linux.json"))),
        (Os::Windows, Some(("windows-x86_64", "windows.json"))),
        (Os::MacOs, None),
    ] {
        let found = catalogue_on(os).map(|c| (c.platform, c.file));
        assert_eq!(found, expected, "{os:?}");
        assert_eq!(available_on(os), expected.is_some(), "{os:?}");
    }
    let fetched = super::refresh::RefreshSource::production().unwrap().file;
    assert_eq!(fetched, catalogue_on(Os::CURRENT).unwrap().file);
}

#[test]
fn the_shipped_catalogue_loads_without_a_warning() {
    let mut warnings = LoadWarnings::default();
    let catalog = Catalog::embedded(&mut warnings);
    assert_eq!(warnings.into_status_message("catalogue"), None);
    assert!(!catalog.generated_at.is_empty(), "not the empty stand-in");
}
