//! Test-only: preset discovery (`preset_discovery.rs`) against the fake plugin's factory:
//! the declared file types and their caps, which presets a file holds for which plugin, a
//! plugin without a factory, and every provider destroyed.

use super::fake_plugin::{
    FakeDiscovery, FakeFactory, FakeState, CONTAINER_PRESET, FAKE_PLUGIN_ID, FAKE_PRESET,
    OTHER_PRESET,
};
use super::preset_discovery::{declared_file_types, presets_for, MAX_FILE_TYPES, MAX_STRING_BYTES};
use super::*;
use std::path::{Path, PathBuf};

/// A folder of the test's own, removed when it ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_preset_discovery_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn types(declared: &[(Option<&str>, Option<&str>)]) -> Arc<FakeState> {
    let state = Arc::new(FakeState::default());
    *state.discovery.lock_ignore_poison() = Some(FakeDiscovery {
        types: declared
            .iter()
            .map(|(n, e)| (n.map(str::to_string), e.map(str::to_string)))
            .collect(),
    });
    state
}

fn fxp() -> Arc<FakeState> {
    types(&[(Some("Fake preset"), Some("fxp"))])
}

fn declared(state: &Arc<FakeState>) -> Vec<super::preset_discovery::PresetFileType> {
    let factory = FakeFactory::new(state.clone());
    unsafe { declared_file_types(factory.discovery_factory()) }
}

fn find(
    state: &Arc<FakeState>,
    path: &Path,
) -> Result<Option<super::preset_discovery::PresetMatch>, String> {
    let factory = FakeFactory::new(state.clone());
    unsafe { presets_for(factory.discovery_factory(), path, FAKE_PLUGIN_ID) }
}

#[test]
fn the_declared_file_types_are_read_and_the_provider_is_destroyed() {
    let state = fxp();
    let list = declared(&state);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].extension, "fxp");
    assert_eq!(list[0].name, "Fake preset");
    assert_eq!(list[0].provider, "com.slimphonic.fake.presets");
    assert_eq!(state.discovery_creates.load(Ordering::Relaxed), 1);
    assert_eq!(state.discovery_destroys.load(Ordering::Relaxed), 1);
}

#[test]
fn a_wildcard_type_matches_every_file_and_a_dot_is_dropped() {
    let dir = TempDir::new("wildcard");
    let state = types(&[(None, None), (Some("x"), Some(".h2p"))]);
    let list = declared(&state);
    assert_eq!(list[0].extension, "", "a null extension means every file");
    assert_eq!(list[1].extension, "h2p");
    let any = dir.file("whatever.sfz", FAKE_PRESET);
    assert_eq!(
        find(&state, &any).unwrap().map(|m| m.load_key),
        Some(None),
        "a wildcard provider is asked about any file"
    );
}

#[test]
fn a_null_name_pointer_is_survived() {
    let state = types(&[(None, Some("fxp"))]);
    let list = declared(&state);
    assert_eq!(
        (list[0].name.as_str(), list[0].extension.as_str()),
        ("", "fxp")
    );
}

#[test]
fn a_provider_that_declares_100_types_is_capped_at_64() {
    let many: Vec<(Option<&str>, Option<&str>)> =
        (0..100).map(|_| (Some("t"), Some("a"))).collect();
    assert_eq!(declared(&types(&many)).len(), MAX_FILE_TYPES);
}

#[test]
fn an_overlong_string_is_cut_at_256_bytes_on_a_character_boundary() {
    // One ASCII byte, then two-byte characters: byte 256 falls inside one.
    let long = format!("a{}", "é".repeat(200));
    let state = types(&[(Some(&long), Some(&long))]);
    let list = declared(&state);
    assert_eq!(list[0].extension.len(), MAX_STRING_BYTES - 1);
    assert!(list[0].extension.chars().skip(1).all(|c| c == 'é'));
    assert_eq!(list[0].name, list[0].extension);
}

#[test]
fn a_file_for_this_plugin_gives_its_preset_and_one_for_another_does_not() {
    let dir = TempDir::new("ids");
    let state = fxp();
    assert_eq!(
        find(&state, &dir.file("a.fxp", FAKE_PRESET)),
        Ok(Some(super::preset_discovery::PresetMatch {
            load_key: None
        }))
    );
    assert_eq!(find(&state, &dir.file("b.fxp", OTHER_PRESET)), Ok(None));
    assert_eq!(find(&state, &dir.file("c.fxp", b"nothing here")), Ok(None));
    assert_eq!(state.discovery_creates.load(Ordering::Relaxed), 3 + 3);
    assert_eq!(
        state.discovery_creates.load(Ordering::Relaxed),
        state.discovery_destroys.load(Ordering::Relaxed)
    );
}

#[test]
fn a_container_with_two_presets_gives_the_load_key_of_this_plugins() {
    let dir = TempDir::new("container");
    let state = fxp();
    let found = find(&state, &dir.file("bank.fxp", CONTAINER_PRESET)).unwrap();
    assert_eq!(found.unwrap().load_key.as_deref(), Some("k2"));
}

#[test]
fn a_file_no_provider_declares_is_never_shown_to_a_provider() {
    let dir = TempDir::new("undeclared");
    let state = fxp();
    assert_eq!(find(&state, &dir.file("kit.sfz", FAKE_PRESET)), Ok(None));
    assert!(state.metadata_calls.lock_ignore_poison().is_empty());
    assert_eq!(
        find(&state, &dir.file("UPPER.FXP", FAKE_PRESET))
            .unwrap()
            .map(|m| m.load_key),
        Some(None),
        "extensions compare without case"
    );
}

#[test]
fn a_provider_that_cannot_read_the_file_gives_its_own_error() {
    let state = fxp();
    let result = find(&state, Path::new("/nonexistent/slimphonic/missing.fxp"));
    assert_eq!(result, Err("cannot read the file".to_string()));
}

#[test]
fn a_plugin_without_a_factory_declares_nothing_and_opens_no_file() {
    let state = Arc::new(FakeState::default());
    let factory = FakeFactory::new(state);
    assert!(factory.discovery_factory().is_null());
    unsafe {
        assert!(declared_file_types(std::ptr::null()).is_empty());
        assert_eq!(
            presets_for(std::ptr::null(), Path::new("a.fxp"), FAKE_PLUGIN_ID),
            Ok(None)
        );
    }
}
