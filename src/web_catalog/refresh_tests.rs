//! Tests for `refresh.rs`: no network. The fixtures in `testdata/catalog_refresh/` were signed
//! once with the system `minisign` by a throwaway key pair (`test_key.pub`; its secret half and
//! the "other" key were discarded), and a fake `curl` serves them.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::refresh::*;
use super::tools::{Tool, ToolCtx};
use super::tools_tests::FakeTools;
use test_tmp::TestDir;

const APP: &str = "0.7.0";
/// Older than every fixture but `older.json`.
const IN_USE: &str = "2026-10-16";

pub(crate) fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata/catalog_refresh")
        .join(name)
}

pub(crate) fn bytes(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

fn test_key_base64() -> String {
    let text = std::fs::read_to_string(fixture("test_key.pub")).unwrap();
    text.lines().nth(1).unwrap().trim().to_string()
}

/// What the fake server answers for one file.
pub(crate) enum Serve {
    File(PathBuf),
    Status(u16),
}

impl Serve {
    fn script(&self) -> String {
        match self {
            Serve::File(path) => format!("cp '{}' \"$out\"\nprintf 200", path.display()),
            Serve::Status(code) => format!("printf '{code}: Not Found' > \"$out\"\nprintf {code}"),
        }
    }
}

/// A curl that answers `*.minisig` with `signature` and anything else with `manifest`.
pub(crate) fn fake(manifest: Serve, signature: Serve) -> FakeTools {
    let script = format!(
        "out=\"\"; url=\"\"\n\
         while [ $# -gt 0 ]; do\n\
           [ \"$1\" = \"-o\" ] && out=\"$2\"\n\
           url=\"$1\"; shift\n\
         done\n\
         case \"$url\" in\n\
           *.minisig)\n{}\n;;\n\
           *)\n{}\n;;\n\
         esac",
        signature.script(),
        manifest.script(),
    );
    FakeTools::new().script(Tool::Curl, &script)
}

pub(crate) fn source(dir: &Path, fakes: &FakeTools) -> RefreshSource {
    RefreshSource {
        dir: dir.to_path_buf(),
        key: test_key_base64(),
        manifest_url: "https://raw.githubusercontent.com/test/catalog/main/linux.json".into(),
        signature_url: "https://raw.githubusercontent.com/test/catalog/main/linux.json.minisig"
            .into(),
        tool_path: Some(fakes.path_env()),
    }
}

fn run(dir: &Path, manifest: Serve, signature: Serve) -> Outcome {
    let fakes = fake(manifest, signature);
    let ctx = ToolCtx {
        path: Some(fakes.path_env()),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    fetch_and_check(&ctx, &source(dir, &fakes), IN_USE, APP)
}

pub(crate) fn served(name: &str) -> Serve {
    Serve::File(fixture(name))
}

fn check_fixture(manifest: &str, signature: &str) -> Result<(), Rejection> {
    let key = public_key(&test_key_base64()).unwrap();
    check(&bytes(manifest), &bytes(signature), &key, IN_USE, APP).map(|_| ())
}

fn refused(outcome: Outcome) -> String {
    match outcome {
        Outcome::Refused(why) => why,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn nothing_cached(dir: &Path) -> bool {
    !dir.join("linux.json").exists() && !dir.join("linux.json.minisig").exists()
}

#[test]
fn the_production_key_parses_as_a_minisign_public_key() {
    assert!(public_key(PUBLIC_KEY).is_ok());
    assert!(public_key("not a key").is_err());
}

#[test]
fn the_production_source_reads_from_the_public_catalogue_repo() {
    assert!(MANIFEST_URL.starts_with("https://raw.githubusercontent.com/"));
    assert_eq!(SIGNATURE_URL, format!("{MANIFEST_URL}.minisig"));
}

#[test]
fn a_newer_signed_catalogue_is_accepted_and_cached() {
    let dir = TestDir::new("slim-tools");
    let outcome = run(
        dir.path(),
        served("newer.json"),
        served("newer.json.minisig"),
    );
    let expected = String::from_utf8(bytes("newer.json")).unwrap();
    assert_eq!(outcome, Outcome::Updated(expected));
    assert_eq!(
        std::fs::read(dir.path().join("linux.json")).unwrap(),
        bytes("newer.json")
    );
    assert_eq!(
        std::fs::read(dir.path().join("linux.json.minisig")).unwrap(),
        bytes("newer.json.minisig")
    );
    assert!(last_check(&RefreshSource {
        dir: dir.path().to_path_buf(),
        ..RefreshSource::production().unwrap()
    })
    .is_some());
    assert!(
        !dir.path().join("download").exists(),
        "the scratch files are gone"
    );
}

#[test]
fn a_legacy_signature_over_the_same_bytes_is_accepted_too() {
    assert_eq!(
        check_fixture("newer.json", "newer.json.legacy.minisig"),
        Ok(())
    );
}

#[test]
fn tampered_bytes_are_refused_and_nothing_is_cached() {
    let dir = TestDir::new("slim-tools");
    let scratch = TestDir::new("slim-tools");
    let mut tampered = bytes("newer.json");
    tampered.extend_from_slice(b" ");
    let path = scratch.path().join("linux.json");
    std::fs::write(&path, tampered).unwrap();
    let why = refused(run(
        dir.path(),
        Serve::File(path),
        served("newer.json.minisig"),
    ));
    assert!(why.contains("signature does not match"), "{why}");
    assert!(nothing_cached(dir.path()));
}

#[test]
fn a_signature_by_another_key_is_refused() {
    let dir = TestDir::new("slim-tools");
    let why = refused(run(
        dir.path(),
        served("newer.json"),
        served("newer.json.other-key.minisig"),
    ));
    assert!(why.contains("unknown key"), "{why}");
    assert!(nothing_cached(dir.path()));
}

#[test]
fn a_garbled_signature_file_is_refused() {
    let dir = TestDir::new("slim-tools");
    let why = refused(run(dir.path(), served("newer.json"), served("newer.json")));
    assert!(why.contains("malformed"), "{why}");
}

#[test]
fn a_missing_signature_is_the_quiet_unsigned_outcome() {
    let dir = TestDir::new("slim-tools");
    let outcome = run(dir.path(), served("newer.json"), Serve::Status(404));
    assert_eq!(outcome, Outcome::Unsigned);
    assert!(nothing_cached(dir.path()));
}

#[test]
fn an_older_catalogue_is_refused() {
    let dir = TestDir::new("slim-tools");
    let why = refused(run(
        dir.path(),
        served("older.json"),
        served("older.json.minisig"),
    ));
    assert!(why.contains("older (2000-01-01)"), "{why}");
    assert!(nothing_cached(dir.path()));
}

#[test]
fn the_catalogue_in_use_published_again_is_up_to_date() {
    let key = public_key(&test_key_base64()).unwrap();
    let result = check(
        &bytes("newer.json"),
        &bytes("newer.json.minisig"),
        &key,
        "2099-01-01",
        APP,
    );
    assert_eq!(result.map(|_| ()), Err(Rejection::UpToDate));
}

#[test]
fn a_catalogue_for_a_newer_app_is_refused() {
    let dir = TestDir::new("slim-tools");
    let why = refused(run(
        dir.path(),
        served("future_app.json"),
        served("future_app.json.minisig"),
    ));
    assert!(why.contains("needs Slimphonic 99.0.0"), "{why}");
}

#[test]
fn a_signed_manifest_that_fails_validation_is_refused() {
    let Err(Rejection::Refused(why)) = check_fixture("invalid.json", "invalid.json.minisig") else {
        panic!("an invalid manifest was taken");
    };
    assert!(why.contains("generated_at"), "{why}");
}

#[test]
fn a_signed_manifest_of_an_unsupported_schema_is_refused() {
    let Err(Rejection::Refused(why)) =
        check_fixture("future_schema.json", "future_schema.json.minisig")
    else {
        panic!("an unsupported schema was taken");
    };
    assert!(why.contains("schema_version 2"), "{why}");
}

#[test]
fn a_server_error_is_unreachable_and_leaves_no_stamp() {
    let dir = TestDir::new("slim-tools");
    let outcome = run(dir.path(), served("newer.json"), Serve::Status(503));
    assert!(matches!(outcome, Outcome::Unreachable(_)), "{outcome:?}");
    assert!(!dir.path().join("last-check").exists());
}

#[test]
fn an_oversized_manifest_is_never_taken() {
    let dir = TestDir::new("slim-tools");
    let scratch = TestDir::new("slim-tools");
    let path = scratch.path().join("linux.json");
    std::fs::write(&path, vec![b' '; MAX_MANIFEST_BYTES as usize + 1]).unwrap();
    let outcome = run(dir.path(), Serve::File(path), served("newer.json.minisig"));
    assert!(matches!(outcome, Outcome::Unreachable(_)), "{outcome:?}");
    assert!(nothing_cached(dir.path()));
}

fn cache_source(dir: &Path) -> RefreshSource {
    RefreshSource {
        dir: dir.to_path_buf(),
        key: test_key_base64(),
        ..RefreshSource::production().unwrap()
    }
}

fn write_cache(dir: &Path, manifest: &[u8], signature: &[u8]) {
    std::fs::write(dir.join("linux.json"), manifest).unwrap();
    std::fs::write(dir.join("linux.json.minisig"), signature).unwrap();
}

#[test]
fn a_verified_cache_newer_than_the_embedded_catalogue_is_loaded() {
    let dir = TestDir::new("slim-tools");
    write_cache(
        dir.path(),
        &bytes("newer.json"),
        &bytes("newer.json.minisig"),
    );
    let cached = load_cached(&cache_source(dir.path()), IN_USE, APP).unwrap();
    assert_eq!(cached.unwrap().generated_at, "2099-01-01");
}

#[test]
fn a_tampered_cache_is_refused_on_load() {
    let dir = TestDir::new("slim-tools");
    let mut tampered = bytes("newer.json");
    tampered[0] = b' ';
    write_cache(dir.path(), &tampered, &bytes("newer.json.minisig"));
    let error = load_cached(&cache_source(dir.path()), IN_USE, APP).unwrap_err();
    assert!(error.contains("signature does not match"), "{error}");
}

#[test]
fn a_cache_without_its_signature_is_refused_on_load() {
    let dir = TestDir::new("slim-tools");
    std::fs::write(dir.path().join("linux.json"), bytes("newer.json")).unwrap();
    assert!(load_cached(&cache_source(dir.path()), IN_USE, APP).is_err());
}

#[test]
fn a_cache_no_newer_than_the_embedded_catalogue_is_quietly_ignored() {
    let dir = TestDir::new("slim-tools");
    write_cache(
        dir.path(),
        &bytes("newer.json"),
        &bytes("newer.json.minisig"),
    );
    assert!(load_cached(&cache_source(dir.path()), "2099-01-01", APP)
        .unwrap()
        .is_none());
    assert!(load_cached(&cache_source(dir.path()), "2099-12-31", APP)
        .unwrap()
        .is_none());
}

#[test]
fn no_cache_loads_nothing() {
    let dir = TestDir::new("slim-tools");
    assert!(load_cached(&cache_source(dir.path()), IN_USE, APP)
        .unwrap()
        .is_none());
}

#[test]
fn a_check_is_due_once_a_day() {
    let now = SystemTime::now();
    assert!(due(None, now));
    assert!(!due(Some(now - Duration::from_secs(3600)), now));
    assert!(due(Some(now - REFRESH_INTERVAL), now));
    assert!(
        due(Some(now + Duration::from_secs(3600)), now),
        "a clock set back"
    );
}
