//! Tests for `download.rs` and `install.rs`, all offline: `curl` is a shell script on a private
//! `PATH` that copies a local fixture to the `-o` file. The archives are real tarballs built
//! with the real `tar`; the plugin inside is a copy of a bundled `.clap`, probed in a child
//! process like a downloaded one.
#![cfg_attr(windows, allow(unused_imports))]

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::data_folder::{read_marker, write_marker, DataMarker, DATA_MARKER};
use super::download::{self, Download};
use super::install::*;
use super::manifest::{self, Catalog, Validated, GITHUB_ASSET_HOSTS, VENDOR_ASSET_HOSTS};
use super::tools::{self, Invocation, Tool, ToolCtx};
use super::tools_tests::FakeTools;
use crate::platform::fs::passwd_home;
use crate::platform::os::Os;
use crate::plugin_format::PluginFormat;
use test_tmp::TestDir;

const URL: &str = "https://github.com/a/b/releases/download/1/fake.tar.gz";

fn bundled_clap() -> PathBuf {
    crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap")
}

fn sha_of(path: &Path) -> String {
    Sha256::digest(std::fs::read(path).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn make_tar(archive: &Path, staging: &Path) {
    let args: Vec<OsString> = vec![
        "-czf".into(),
        archive.into(),
        "-C".into(),
        staging.into(),
        "pre".into(),
    ];
    tools::run(Invocation::new(Tool::Tar, args)).unwrap();
}

/// A catalogue holding one entry, built from the same shape the manifest tests use.
fn catalog_with(edit: impl FnOnce(&mut Value)) -> Validated<Catalog> {
    let mut e = json!({
        "catalog_id": "fake", "name": "Fake", "vendor": "Someone", "kind": "effect",
        "experimental": false,
        "license": {"spdx": "MIT", "url": "https://github.com/a/b", "kind": "open-source"},
        "description": "A plugin.",
        "image": {"url": "https://open-audio-stack.github.io/x.jpg", "sha256": ""},
        "homepage": "https://example.org/", "source": "https://github.com/a/b",
        "github": {"owner": "a", "repo": "b", "snapshot": {
            "stars": 10, "pushed_at": null, "latest_release": "1", "at": "2026-10-09"}},
        "score": {"editors_pick": true, "note": "", "tested_with": null},
        "formats": {
            "clap": {"plugin_ids": ["com.slimphonic.delay"], "features": ["audio-effect"],
                "paths": ["pre/Fake.clap"]},
            "vst3": null},
        "content": null,
        "rolling_tag": false,
        "install": {(host_platform()): {
            "kind": "github-release-asset", "version": "1.0",
            "url": URL, "sha256": "a".repeat(64), "size_bytes": 1000, "archive": "tar.gz",
            "companions": [], "min_glibc": null, "distro_hint": null,
            "post_install_notes": null, "link_url": null, "link_label": null}}
    });
    edit(&mut e);
    let doc = json!({"schema_version": 1, "generated_at": "2026-10-09",
                     "min_app_version": "0.7.0", "plugins": [e]});
    manifest::validate(&doc.to_string()).unwrap_or_else(|e| panic!("{e:?}"))
}

/// The fixtures' one build is for the system the tests run on.
pub(crate) fn host_platform() -> &'static str {
    super::catalogue_on(Os::CURRENT).unwrap().platform
}

fn set_install(e: &mut Value, key: &str, value: Value) {
    e["install"][host_platform()][key] = value;
}

/// A scratch machine: a fixture tarball, a fake curl serving it, a target and a cache dir.
pub(crate) struct Rig {
    pub(crate) _tmp: TestDir,
    pub(crate) fakes: FakeTools,
    pub(crate) target: PathBuf,
    pub(crate) cache: PathBuf,
    /// The `~/.u-he` stand-in.
    pub(crate) data: PathBuf,
    archive: PathBuf,
    sha: String,
    size: u64,
}

impl Rig {
    /// `layout` fills the staging dir's `pre/` before it is tarred.
    fn new(layout: impl FnOnce(&Path)) -> Self {
        Self::with_curl(layout, |archive| {
            format!("cp '{}' \"$out\"", archive.display())
        })
    }

    /// `curl_body` is the script after the `-o` argument has been read into `$out`.
    pub(crate) fn with_curl(
        layout: impl FnOnce(&Path),
        curl_body: impl FnOnce(&Path) -> String,
    ) -> Self {
        let tmp = TestDir::new("slim-tools");
        let staging = tmp.path().join("staging");
        std::fs::create_dir_all(staging.join("pre")).unwrap();
        layout(&staging.join("pre"));
        let archive = tmp.path().join("fixture.tar.gz");
        make_tar(&archive, &staging);
        let script = format!(
            "out=\"\"\nwhile [ $# -gt 0 ]; do [ \"$1\" = \"-o\" ] && out=\"$2\"; shift; done\n{}\n\
             echo \"200 https://github.com/a/b\"",
            curl_body(&archive)
        );
        let fakes = FakeTools::new().script(Tool::Curl, &script);
        let target = tmp.path().join("target");
        let cache = tmp.path().join("cache");
        let data = tmp.path().join("u-he");
        Rig {
            sha: sha_of(&archive),
            size: std::fs::metadata(&archive).unwrap().len(),
            _tmp: tmp,
            fakes,
            target,
            cache,
            data,
            archive,
        }
    }

    pub(crate) fn with_plugin() -> Self {
        Self::new(|pre| {
            std::fs::copy(bundled_clap(), pre.join("Fake.clap")).unwrap();
        })
    }

    pub(crate) fn env(&self) -> PlanEnv {
        PlanEnv {
            target_dirs: PluginFormat::catalogue_formats()
                .map(|f| (f, Ok(self.target.clone())))
                .collect(),
            uhe_dir: Ok(self.data.clone()),
            xdg_data_dir: Ok(self.data.clone()),
            content_dir: Ok(self.data.clone()),
            cache_dir: self.cache.clone(),
            glibc: Some("2.39".into()),
            missing_tools: Vec::new(),
            free_bytes: |_| u64::MAX,
            tool_path: Some(self.fakes.path_env()),
        }
    }

    pub(crate) fn catalog(&self, edit: impl FnOnce(&mut Value)) -> Validated<Catalog> {
        catalog_with(|e| {
            set_install(e, "sha256", json!(self.sha));
            set_install(e, "size_bytes", json!(self.size));
            edit(e);
        })
    }

    pub(crate) fn plan(
        &self,
        catalog: &Validated<Catalog>,
        installed: &[Record],
    ) -> PlannedInstall {
        let plan =
            plan_install_in(&self.env(), catalog, "fake", installed, &HashMap::new()).unwrap();
        if cfg!(windows) {
            // The fake curl is a shell script; a verified copy in the cache needs no download.
            std::fs::create_dir_all(&plan.work_dir).unwrap();
            std::fs::copy(&self.archive, plan.work_dir.join("fake.tar.gz")).unwrap();
        }
        plan
    }

    /// Installs and, like the app once it has saved the record, clears the data marker.
    fn run(&self, plan: &PlannedInstall) -> Result<Record, InstallError> {
        let record = install(plan, &Arc::new(AtomicBool::new(false)), &|_| {})?;
        record_saved(&record);
        Ok(record)
    }
}

pub(crate) fn names_in(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

// ---- end to end -----------------------------------------------------------------------

#[test]
fn installs_a_clap_and_its_companion_and_the_scan_finds_it() {
    let rig = Rig::new(|pre| {
        std::fs::copy(bundled_clap(), pre.join("Fake.clap")).unwrap();
        std::fs::write(pre.join("libcompanion.so"), b"companion bytes").unwrap();
        std::fs::write(pre.join("README"), b"not extracted").unwrap();
    });
    let catalog = rig.catalog(|e| set_install(e, "companions", json!(["pre/libcompanion.so"])));
    let plan = rig.plan(&catalog, &[]);
    let steps = Mutex::new(Vec::new());
    let record = install(&plan, &Arc::new(AtomicBool::new(false)), &|s| {
        steps.lock().unwrap().push(s)
    })
    .unwrap();

    assert_eq!(record.catalog_id, "fake");
    assert_eq!(record.version, "1.0");
    assert_eq!(
        record.files,
        [
            (PluginFormat::Clap, rig.target.join("Fake.clap")),
            (PluginFormat::Clap, rig.target.join("libcompanion.so")),
        ]
    );
    assert_eq!(names_in(&rig.target), ["Fake.clap", "libcompanion.so"]);
    let found = crate::clap_host::scan_dirs(
        std::slice::from_ref(&rig.target),
        &crate::plugin_library::ScanSafety::NONE,
    );
    assert!(found.iter().any(|p| p.plugin_id == "com.slimphonic.delay"));

    let steps = steps.into_inner().unwrap();
    let mut order: Vec<&str> = steps
        .iter()
        .map(|s| match s {
            Step::Downloading { .. } => "download",
            Step::Verifying => "verify",
            Step::Listing => "list",
            Step::Extracting => "extract",
            Step::Probing => "probe",
            Step::Placing => "place",
            Step::Skipped(_) => "skip",
        })
        .collect();
    order.dedup();
    let steps = ["download", "verify", "list", "extract", "probe", "place"];
    assert_eq!(order, steps[if cfg!(windows) { 2 } else { 0 }..]);

    // Clean afterwards: no scratch, no lock, the verified archive kept for an offline re-install.
    let work = rig.cache.join("fake");
    assert_eq!(names_in(&work), ["fake.tar.gz"]);
}

#[test]
fn a_second_install_reuses_the_verified_archive_without_curl() {
    let rig = Rig::with_plugin();
    let catalog = rig.catalog(|_| {});
    let first = rig.run(&rig.plan(&catalog, &[])).unwrap();
    // Curl is now missing: only the cached, verified archive can satisfy this.
    let broken = FakeTools::new().script(Tool::Curl, "exit 22");
    let mut plan = rig.plan(&catalog, std::slice::from_ref(&first));
    plan.tool_path = Some(broken.path_env());
    let again = rig.run(&plan).unwrap();
    assert_eq!(again.files, first.files);
}

#[test]
fn an_update_replaces_only_what_the_record_lists() {
    let rig = Rig::with_plugin();
    let catalog = rig.catalog(|_| {});
    let first = rig.run(&rig.plan(&catalog, &[])).unwrap();
    let second = rig
        .run(&rig.plan(&catalog, std::slice::from_ref(&first)))
        .unwrap();
    assert_eq!(second.files, first.files);
    assert_eq!(names_in(&rig.target), ["Fake.clap"], "no .tmp left behind");
}

#[test]
fn an_unrecorded_file_with_the_same_name_is_never_replaced() {
    let rig = Rig::with_plugin();
    std::fs::create_dir_all(&rig.target).unwrap();
    std::fs::write(rig.target.join("Fake.clap"), b"the user's own build").unwrap();
    let catalog = rig.catalog(|_| {});
    let why = rig.run(&rig.plan(&catalog, &[])).unwrap_err().to_string();
    assert!(why.contains("already in"), "{why}");
    assert!(why.contains("remove it first"), "{why}");
    assert_eq!(
        std::fs::read(rig.target.join("Fake.clap")).unwrap(),
        b"the user's own build"
    );
}

#[test]
fn another_entrys_record_does_not_license_a_replacement_either() {
    let rig = Rig::with_plugin();
    std::fs::create_dir_all(&rig.target).unwrap();
    std::fs::write(rig.target.join("Fake.clap"), b"other entry's file").unwrap();
    let other = Record {
        catalog_id: "other".into(),
        version: "1".into(),
        files: vec![(PluginFormat::Clap, rig.target.join("Fake.clap"))],
        installed_at: 0,
        data_dirs: Vec::new(),
        data_files: None,
        content: None,
    };
    let catalog = rig.catalog(|_| {});
    let why = rig.run(&rig.plan(&catalog, &[other])).unwrap_err();
    assert!(why.to_string().contains("remove it first"), "{why}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_symlink_member_the_glob_matches_is_rejected_before_extraction() {
    let rig = Rig::new(|pre| {
        std::os::unix::fs::symlink("/etc/hostname", pre.join("Fake.clap")).unwrap();
    });
    let catalog = rig.catalog(|_| {});
    let why = rig.run(&rig.plan(&catalog, &[])).unwrap_err().to_string();
    assert!(why.contains("link or device"), "{why}");
    assert!(names_in(&rig.target).is_empty());
    let work = rig.cache.join("fake");
    assert!(
        !names_in(&work).iter().any(|n| n.starts_with("extract")),
        "nothing was extracted"
    );
}

#[test]
fn an_archive_that_expands_past_the_ratio_cap_is_rejected() {
    let rig = Rig::new(|pre| {
        std::fs::copy(bundled_clap(), pre.join("Fake.clap")).unwrap();
    });
    // Declare the archive far smaller than it is, so the listing's total exceeds the cap.
    let catalog = rig.catalog(|e| set_install(e, "size_bytes", json!(rig.size / 100)));
    let mut plan = rig.plan(&catalog, &[]);
    // The kill-switch would stop the (larger than declared) download first; serve the cache.
    std::fs::create_dir_all(&plan.work_dir).unwrap();
    std::fs::copy(&rig.archive, plan.work_dir.join("fake.tar.gz")).unwrap();
    plan.entry.rolling_tag = false;
    let why = rig.run(&plan).unwrap_err().to_string();
    assert!(why.contains("expand"), "{why}");
}

#[test]
fn a_bundle_directory_is_exchanged_over_a_recorded_one_and_leaves_no_old_files() {
    let rig = Rig::new(|pre| {
        std::fs::create_dir_all(pre.join("Fake.clap")).unwrap();
        std::fs::copy(bundled_clap(), pre.join("Fake.clap/Fake.clap")).unwrap();
        std::fs::write(pre.join("Fake.clap/new.txt"), b"new").unwrap();
    });
    let old_bundle = rig.target.join("Fake.clap");
    std::fs::create_dir_all(&old_bundle).unwrap();
    std::fs::write(old_bundle.join("old.txt"), b"old").unwrap();
    let previous = Record {
        catalog_id: "fake".into(),
        version: "0".into(),
        files: vec![(PluginFormat::Clap, old_bundle.clone())],
        installed_at: 0,
        data_dirs: Vec::new(),
        data_files: None,
        content: None,
    };
    let catalog = rig.catalog(|_| {});
    let record = rig.run(&rig.plan(&catalog, &[previous])).unwrap();

    assert_eq!(record.files, [(PluginFormat::Clap, old_bundle.clone())]);
    assert_eq!(names_in(&old_bundle), ["Fake.clap", "new.txt"]);
    assert_eq!(
        names_in(&rig.target),
        ["Fake.clap"],
        "the old tree and temp are gone"
    );
    let found = crate::clap_host::scan_dirs(
        std::slice::from_ref(&rig.target),
        &crate::plugin_library::ScanSafety::NONE,
    );
    assert!(found.iter().any(|p| p.plugin_id == "com.slimphonic.delay"));
}

#[test]
fn a_replacement_that_cannot_be_renamed_in_leaves_the_old_plugin_in_place() {
    let dir = TestDir::new("slim-tools");
    let (file, bundle) = (dir.path().join("A.clap"), dir.path().join("B.clap"));
    std::fs::write(&file, b"old").unwrap();
    std::fs::create_dir(&bundle).unwrap();
    std::fs::write(bundle.join("B.clap"), b"old").unwrap();
    for old in [&file, &bundle] {
        swap_in(&dir.path().join("missing"), old).unwrap_err();
    }
    assert_eq!(names_in(dir.path()), ["A.clap", "B.clap"]);
    assert_eq!(std::fs::read(&file).unwrap(), b"old");
    assert_eq!(std::fs::read(bundle.join("B.clap")).unwrap(), b"old");
}

/// Windows renames a loaded library but does not delete it: its file or bundle stays aside,
/// unseen by the scan, until the start-up sweep.
#[test]
fn a_loaded_file_or_bundle_updates_and_uninstalls_and_the_sweep_takes_what_stayed() {
    for library in ["Fake.clap", "Fake.clap/Fake.clap"] {
        let rig = Rig::new(|pre| {
            let library = pre.join(library);
            std::fs::create_dir_all(library.parent().unwrap()).unwrap();
            std::fs::copy(bundled_clap(), library).unwrap();
        });
        let catalog = rig.catalog(|_| {});
        // SAFETY: our own bundled plugin; its entry is never called.
        let load = || unsafe { libloading::Library::new(rig.target.join(library)) }.unwrap();
        let first = rig.run(&rig.plan(&catalog, &[])).unwrap();
        let held = load();
        let record = rig.run(&rig.plan(&catalog, &[first])).expect(library);
        // Let go first: Windows answers a second load of a path with the module it still holds.
        drop(held);
        let held = load();
        uninstall_in(&record, &[], |_, _| true, &dirs_for(&rig.target), &[]).expect(library);

        let aside = names_in(&rig.target);
        let stayed = if cfg!(windows) { 2 } else { 0 };
        assert_eq!(aside.len(), stayed, "{library}: {aside:?}");
        assert!(crate::plugin_library::plugins_under(&rig.target, "clap").is_empty());
        drop(held);
        sweep_leftovers(std::slice::from_ref(&rig.target), &[]);
        assert!(names_in(&rig.target).is_empty(), "{library}");
    }
}

#[test]
fn a_new_bundle_directory_is_renamed_into_place() {
    let rig = Rig::new(|pre| {
        std::fs::create_dir_all(pre.join("Fake.clap")).unwrap();
        std::fs::copy(bundled_clap(), pre.join("Fake.clap/Fake.clap")).unwrap();
    });
    let catalog = rig.catalog(|_| {});
    let record = rig.run(&rig.plan(&catalog, &[])).unwrap();
    assert!(rig.target.join("Fake.clap/Fake.clap").is_file());
    assert_eq!(record.files.len(), 1);
}

#[test]
fn a_plugin_that_cannot_load_is_dropped_and_nothing_is_installed() {
    let rig = Rig::new(|pre| {
        std::fs::write(pre.join("Fake.clap"), b"not an ELF file").unwrap();
    });
    let catalog = rig.catalog(|_| {});
    let skipped = Mutex::new(Vec::new());
    let plan = rig.plan(&catalog, &[]);
    let why = install(&plan, &Arc::new(AtomicBool::new(false)), &|s| {
        if let Step::Skipped(note) = s {
            skipped.lock().unwrap().push(note);
        }
    })
    .unwrap_err()
    .to_string();
    assert!(why.contains("no usable plugin"), "{why}");
    assert!(why.contains("Fake.clap"), "{why}");
    assert_eq!(skipped.lock().unwrap().len(), 1);
    assert!(names_in(&rig.target).is_empty());
}

#[test]
fn a_live_lock_refuses_a_second_install_and_a_dead_one_is_taken_over() {
    let rig = Rig::with_plugin();
    let catalog = rig.catalog(|_| {});
    let plan = rig.plan(&catalog, &[]);
    std::fs::create_dir_all(&plan.work_dir).unwrap();
    let lock = plan.work_dir.join("install.lock");
    std::fs::write(&lock, std::process::id().to_string()).unwrap();
    let why = rig.run(&plan).unwrap_err().to_string();
    assert!(why.contains("already being installed"), "{why}");
    assert!(lock.exists(), "the other install's lock is left alone");
    std::fs::write(&lock, "4000000000").unwrap();
    rig.run(&plan).unwrap();
    assert!(!lock.exists(), "released at the end");
}

// ---- download and checksum ------------------------------------------------------------

#[test]
#[cfg(target_os = "linux")]
fn a_checksum_mismatch_deletes_the_file_and_names_the_cause() {
    let rig = Rig::with_plugin();
    let wrong = "0".repeat(64);
    let catalog = rig.catalog(|e| set_install(e, "sha256", json!(wrong)));
    let plan = rig.plan(&catalog, &[]);
    let why = rig.run(&plan).unwrap_err().to_string();
    assert_eq!(why, "the download was corrupted");
    assert!(!plan.work_dir.join("fake.tar.gz").exists());

    let rolling = rig.catalog(|e| {
        set_install(e, "sha256", json!(wrong));
        e["rolling_tag"] = json!(true);
    });
    let why = rig.run(&rig.plan(&rolling, &[])).unwrap_err().to_string();
    assert_eq!(why, "checksum mismatch: the catalogue may be out of date");
}

/// `sha_of` uses the same crate as the code under test, so only a literal catches a change.
#[test]
fn sha256_of_abc_is_the_known_vector() {
    let dir = TestDir::new("slim-tools");
    let file = dir.path().join("abc");
    std::fs::write(&file, b"abc").unwrap();
    assert_eq!(
        download::sha256_file(&file).unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn verify_sha256_accepts_the_right_hash_and_keeps_the_file() {
    let dir = TestDir::new("slim-tools");
    let file = dir.path().join("a");
    std::fs::write(&file, b"hello").unwrap();
    let expected = sha_of(&file);
    download::verify_sha256(&file, &expected, false).unwrap();
    assert!(file.exists());
}

#[test]
#[cfg(target_os = "linux")]
fn cancelling_mid_download_ends_cancelled_and_places_nothing() {
    let rig = Rig::with_curl(
        |pre| std::fs::write(pre.join("Fake.clap"), b"x").unwrap(),
        |_| "printf 'partial' > \"$out\"; sleep 20".to_string(),
    );
    let catalog = rig.catalog(|_| {});
    let plan = rig.plan(&catalog, &[]);
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        flag.store(true, Ordering::Relaxed);
    });
    let started = Instant::now();
    let result = install(&plan, &cancel, &|_| {});
    canceller.join().unwrap();
    assert_eq!(result, Err(InstallError::Cancelled));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "curl was killed"
    );
    assert!(names_in(&rig.target).is_empty());
    assert!(
        names_in(&plan.work_dir).contains(&"fake.tar.gz.part".to_string()),
        "the partial stays for a resume"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn a_download_past_the_size_limit_is_killed_and_removed() {
    let dir = TestDir::new("slim-tools");
    let fakes = FakeTools::new().script(
        Tool::Curl,
        "while [ $# -gt 0 ]; do [ \"$1\" = \"-o\" ] && out=\"$2\"; shift; done\n\
         head -c 3000000 /dev/zero > \"$out\"; sleep 20",
    );
    let ctx = ToolCtx {
        path: Some(fakes.path_env()),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let dest = dir.path().join("big.bin");
    let started = Instant::now();
    let err = download::download(
        &ctx,
        &Download {
            url: URL,
            dest: &dest,
            size_bytes: 1000,
            hosts: Some(&GITHUB_ASSET_HOSTS),
        },
        &|_| {},
    )
    .unwrap_err();
    assert!(err.to_string().contains("larger than"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(!dest.exists());
    assert!(
        names_in(dir.path()).is_empty(),
        "the oversized partial is deleted"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn a_resume_the_server_cannot_continue_deletes_the_partial_so_the_next_try_starts_over() {
    let dir = TestDir::new("slim-tools");
    let fakes = FakeTools::new().script(Tool::Curl, "exit 33");
    let ctx = ToolCtx {
        path: Some(fakes.path_env()),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let dest = dir.path().join("a.bin");
    let part = dir.path().join("a.bin.part");
    std::fs::write(&part, b"half").unwrap();
    let req = Download {
        url: URL,
        dest: &dest,
        size_bytes: 100,
        hosts: Some(&GITHUB_ASSET_HOSTS),
    };
    assert!(download::download(&ctx, &req, &|_| {}).is_err());
    assert!(!part.exists());
}

#[test]
#[cfg(target_os = "linux")]
fn progress_reports_the_growing_file() {
    let dir = TestDir::new("slim-tools");
    let fakes = FakeTools::new().script(
        Tool::Curl,
        "while [ $# -gt 0 ]; do [ \"$1\" = \"-o\" ] && out=\"$2\"; shift; done\n\
         printf 'abcde' > \"$out\"; sleep 1\necho '200 https://github.com/a/b'",
    );
    let ctx = ToolCtx {
        path: Some(fakes.path_env()),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let dest = dir.path().join("a.bin");
    let seen = AtomicU64::new(0);
    download::download(
        &ctx,
        &Download {
            url: URL,
            dest: &dest,
            size_bytes: 100,
            hosts: Some(&GITHUB_ASSET_HOSTS),
        },
        &|bytes| {
            seen.fetch_max(bytes, Ordering::Relaxed);
        },
    )
    .unwrap();
    assert_eq!(seen.load(Ordering::Relaxed), 5);
    assert_eq!(std::fs::read(&dest).unwrap(), b"abcde");
}

#[test]
#[cfg(target_os = "linux")]
fn a_redirect_to_another_host_is_refused() {
    let dir = TestDir::new("slim-tools");
    let fakes = FakeTools::new().script(
        Tool::Curl,
        "while [ $# -gt 0 ]; do [ \"$1\" = \"-o\" ] && out=\"$2\"; shift; done\n\
         printf 'x' > \"$out\"\necho '200 https://evil.example/x'",
    );
    let ctx = ToolCtx {
        path: Some(fakes.path_env()),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let dest = dir.path().join("a.bin");
    let req = Download {
        url: URL,
        dest: &dest,
        size_bytes: 100,
        hosts: Some(&GITHUB_ASSET_HOSTS),
    };
    let err = download::download(&ctx, &req, &|_| {}).unwrap_err();
    assert!(err.to_string().contains("redirected"), "{err}");
    assert!(!dest.exists());
}

/// Whether a download whose fake curl reports it ended on `https://<end>/x` is accepted for
/// an install kind with `hosts`.
fn ends_on(end: &str, hosts: &[&str]) -> bool {
    let dir = TestDir::new("slim-tools");
    let fakes = FakeTools::new().script(
        Tool::Curl,
        &format!(
            "while [ $# -gt 0 ]; do [ \"$1\" = \"-o\" ] && out=\"$2\"; shift; done\n\
             printf 'x' > \"$out\"\necho '200 https://{end}/x'"
        ),
    );
    let ctx = ToolCtx {
        path: Some(fakes.path_env()),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let dest = dir.path().join("a.bin");
    let req = Download {
        url: URL,
        dest: &dest,
        size_bytes: 100,
        hosts: Some(hosts),
    };
    download::download(&ctx, &req, &|_| {}).is_ok()
}

/// The hosts are per install kind: a GitHub release asset may not end on a vendor's host,
/// nor a vendor download on GitHub's; each ends fine on its own.
#[test]
#[cfg(target_os = "linux")]
fn a_redirect_must_end_on_the_install_kinds_own_hosts() {
    assert!(!ends_on("dl.u-he.com", &GITHUB_ASSET_HOSTS));
    assert!(!ends_on(
        "release-assets.githubusercontent.com",
        &VENDOR_ASSET_HOSTS
    ));
    assert!(ends_on(
        "release-assets.githubusercontent.com",
        &GITHUB_ASSET_HOSTS
    ));
    assert!(ends_on("uhe-dl.b-cdn.net", &VENDOR_ASSET_HOSTS));
    assert!(!ends_on("uhe-dl.b-cdn.net", &[]));
}

/// A GitLab file ends on `gitlab.com` itself (no storage host: GitLab served every shape
/// we pin straight from there); anywhere else, GitLab's pages and GitHub's storage included,
/// is refused.
#[test]
#[cfg(target_os = "linux")]
fn a_gitlab_download_must_end_on_gitlab_com() {
    let hosts = manifest::InstallKind::GitlabAsset.asset_hosts();
    assert!(ends_on("gitlab.com", hosts));
    for end in [
        "librearp.gitlab.io",
        "gitlab.io",
        "www.gitlab.com",
        "gitlab.com.evil.example",
        "release-assets.githubusercontent.com",
        "evil.example",
    ] {
        assert!(!ends_on(end, hosts), "{end}");
    }
    assert!(!ends_on("gitlab.com", &GITHUB_ASSET_HOSTS));
}

#[test]
fn the_download_constants() {
    assert_eq!(download::POLL, Duration::from_millis(250));
    assert_eq!(download::max_download_bytes(100_000_000), 106_048_576);
    let req = tools::curl_download(&tools::CurlDownload {
        url: URL,
        dest: Path::new("/tmp/x"),
        max_bytes: 1,
        resume: false,
    })
    .unwrap();
    let args = req.argv();
    let at = args.iter().position(|a| a == "--speed-time").unwrap();
    assert_eq!(args[at + 1], "60");
}

#[test]
fn the_install_constants() {
    assert_eq!(CONFIRM_BYTES, 200 * 1024 * 1024);
    assert_eq!(ARCHIVE_CACHE_BYTES, 2 * 1024 * 1024 * 1024);
    assert_eq!(FREE_SPACE_FACTOR, 2);
}

// ---- refusals -------------------------------------------------------------------------

#[test]
fn a_manual_link_entry_is_link_only() {
    let rig = Rig::with_plugin();
    let catalog = catalog_with(|e| {
        e["formats"]["clap"]["paths"] = json!([]);
        e["install"][host_platform()] = json!({
            "kind": "manual-link", "version": null, "url": null, "sha256": null,
            "size_bytes": null, "archive": "none", "companions": [], "min_glibc": null,
            "distro_hint": null, "post_install_notes": null,
            "link_url": "https://vital.audio", "link_label": "Open"});
    });
    let err = plan_install_in(&rig.env(), &catalog, "fake", &[], &HashMap::new()).unwrap_err();
    assert_eq!(err, Refusal::LinkOnly("https://vital.audio".into()));
}

#[test]
fn a_system_copy_of_the_plugin_refuses_the_install() {
    let rig = Rig::with_plugin();
    let catalog = rig.catalog(|_| {});
    let mut scanned = HashMap::new();
    scanned.insert(
        "com.slimphonic.delay".to_string(),
        PathBuf::from("/usr/lib/clap/delay.clap"),
    );
    let err = plan_install_in(&rig.env(), &catalog, "fake", &[], &scanned).unwrap_err();
    assert_eq!(
        err.to_string(),
        "installed by your system at /usr/lib/clap/delay.clap"
    );
    // A copy in our own folder is just an earlier install.
    scanned.insert(
        "com.slimphonic.delay".to_string(),
        rig.target.join("delay.clap"),
    );
    plan_install_in(&rig.env(), &catalog, "fake", &[], &scanned).unwrap();
}

#[test]
fn a_missing_tool_refuses_the_install() {
    let rig = Rig::with_plugin();
    let catalog = rig.catalog(|_| {});
    let mut env = rig.env();
    env.missing_tools = vec![Tool::Tar];
    let err = plan_install_in(&env, &catalog, "fake", &[], &HashMap::new()).unwrap_err();
    assert_eq!(err, Refusal::MissingTool(Tool::Tar));
    // An unrelated missing tool does not matter for a tarball.
    env.missing_tools = vec![Tool::SevenZ, Tool::Unzip];
    plan_install_in(&env, &catalog, "fake", &[], &HashMap::new()).unwrap();
    // But curl is always needed.
    env.missing_tools = vec![Tool::Curl];
    assert_eq!(
        plan_install_in(&env, &catalog, "fake", &[], &HashMap::new()).unwrap_err(),
        Refusal::MissingTool(Tool::Curl)
    );
}

#[test]
fn a_build_needing_a_newer_glibc_is_refused() {
    let rig = Rig::with_plugin();
    let catalog = rig.catalog(|e| set_install(e, "min_glibc", json!("2.40")));
    let err = plan_install_in(&rig.env(), &catalog, "fake", &[], &HashMap::new()).unwrap_err();
    assert_eq!(
        err,
        Refusal::GlibcTooOld {
            needs: "2.40".into(),
            have: "2.39".into()
        }
    );
    let ok = rig.catalog(|e| set_install(e, "min_glibc", json!("2.39")));
    plan_install_in(&rig.env(), &ok, "fake", &[], &HashMap::new()).unwrap();
    assert!(glibc_older("2.9", "2.31"), "compared as numbers, not text");
    assert!(!glibc_older("2.31", "2.9"));
}

#[test]
fn less_than_twice_the_archive_in_free_space_is_refused() {
    let rig = Rig::with_plugin();
    let catalog = rig.catalog(|e| set_install(e, "size_bytes", json!(1_000_000)));
    let mut env = rig.env();
    env.free_bytes = |_| 1_999_999;
    let err = plan_install_in(&env, &catalog, "fake", &[], &HashMap::new()).unwrap_err();
    assert_eq!(
        err,
        Refusal::NoSpace {
            needs: 2_000_000,
            have: 1_999_999
        }
    );
    env.free_bytes = |_| 2_000_000;
    plan_install_in(&env, &catalog, "fake", &[], &HashMap::new()).unwrap();
}

#[test]
fn clap_is_chosen_when_both_formats_exist_and_vst3_only_for_vst3_only_entries() {
    let rig = Rig::with_plugin();
    let both = rig.catalog(|e| {
        e["formats"]["vst3"] = json!({"class_ids": [], "bundles": ["pre/Fake.vst3"]});
    });
    let plan = rig.plan(&both, &[]);
    assert_eq!(plan.format, PluginFormat::Clap);
    assert_eq!(plan.target_dir, rig.target);

    let mut env = rig.env();
    env.set_target_dir(PluginFormat::Vst3, Ok(rig.target.join("vst3")));
    let vst3_only = rig.catalog(|e| {
        e["formats"]["clap"] = Value::Null;
        e["formats"]["vst3"] = json!({"class_ids": [], "bundles": ["pre/Fake.vst3"]});
    });
    let plan = plan_install_in(&env, &vst3_only, "fake", &[], &HashMap::new()).unwrap();
    assert_eq!(plan.format, PluginFormat::Vst3);
    assert_eq!(plan.target_dir, rig.target.join("vst3"));
}

#[test]
fn a_format_with_no_install_folder_refuses_with_the_reason() {
    let rig = Rig::with_plugin();
    let mut env = rig.env();
    env.set_target_dir(PluginFormat::Clap, Err("no home directory found".into()));
    let err = plan_install_in(&env, &rig.catalog(|_| {}), "fake", &[], &HashMap::new());
    assert_eq!(
        err.unwrap_err(),
        Refusal::NoTargetDir("no home directory found".into())
    );
}

#[test]
fn an_unknown_id_is_refused() {
    let rig = Rig::with_plugin();
    let catalog = rig.catalog(|_| {});
    let err = plan_install_in(&rig.env(), &catalog, "nope", &[], &HashMap::new());
    assert_eq!(err.unwrap_err(), Refusal::UnknownEntry);
}

// ---- a data folder (u-he) -------------------------------------------------------------

/// A u-he style archive: `pre/install.sh` beside the data folder `pre/Z`, which holds the
/// library (here a CLAP, so the child probe has something real to load), data and presets.
pub(crate) fn uhe_rig() -> Rig {
    Rig::new(|pre| {
        std::fs::write(pre.join("install.sh"), b"#!/bin/sh\nexit 1\n").unwrap();
        let z = pre.join("Z");
        std::fs::create_dir_all(z.join("Data/Skins")).unwrap();
        std::fs::create_dir_all(z.join("Presets/Z")).unwrap();
        std::fs::copy(bundled_clap(), z.join("Z.64.so")).unwrap();
        std::fs::write(z.join("Data/Skins/a [x].png"), b"skin").unwrap();
        std::fs::write(z.join("Presets/Z/Init.h2p"), b"preset v1").unwrap();
    })
}

pub(crate) fn uhe_catalog(rig: &Rig) -> Validated<Catalog> {
    rig.catalog(|e| {
        set_install(e, "data", json!({"install_to": "UHeData", "path": "pre/Z"}));
        e["formats"]["clap"]["paths"] = json!(["pre/Z/Z.64.so"]);
    })
}

#[test]
fn a_data_folder_entry_places_its_folder_and_a_copied_library() {
    let rig = uhe_rig();
    let catalog = uhe_catalog(&rig);
    let plan = rig.plan(&catalog, &[]);
    assert_eq!(plan.data_dir.as_deref(), Some(rig.data.as_path()));
    let record = rig.run(&plan).unwrap();

    assert_eq!(
        record.files,
        [(PluginFormat::Clap, rig.target.join("Z.clap"))]
    );
    assert_eq!(record.data_dirs, [rig.data.join("Z")]);
    assert_eq!(names_in(&rig.target), ["Z.clap"]);
    let library = std::fs::symlink_metadata(rig.target.join("Z.clap")).unwrap();
    assert!(library.is_file(), "a copy, never a link");
    assert_eq!(names_in(&rig.data), ["Z"]);
    assert_eq!(
        names_in(&rig.data.join("Z")),
        ["Data", "Presets", "Z.64.so"]
    );
    assert_eq!(
        std::fs::read(rig.data.join("Z/Data/Skins/a [x].png")).unwrap(),
        b"skin"
    );
    // The vendor's script is never extracted, let alone run.
    assert!(!rig.cache.join("fake").join("pre").exists());
    let found = crate::clap_host::scan_dirs(
        std::slice::from_ref(&rig.target),
        &crate::plugin_library::ScanSafety::NONE,
    );
    assert!(found.iter().any(|p| p.plugin_id == "com.slimphonic.delay"));
    assert_eq!(names_in(&rig.cache.join("fake")), ["fake.tar.gz"]);
}

#[test]
fn a_data_folder_not_installed_by_us_is_never_replaced() {
    let rig = uhe_rig();
    let catalog = uhe_catalog(&rig);
    std::fs::create_dir_all(rig.data.join("Z/Presets")).unwrap();
    std::fs::write(rig.data.join("Z/Presets/mine.h2p"), b"mine").unwrap();
    let why = rig.run(&rig.plan(&catalog, &[])).unwrap_err().to_string();
    assert!(why.contains("already exists"), "{why}");
    assert_eq!(
        std::fs::read(rig.data.join("Z/Presets/mine.h2p")).unwrap(),
        b"mine"
    );
    assert_eq!(names_in(&rig.data.join("Z")), ["Presets"]);
    assert!(
        names_in(&rig.target).is_empty(),
        "no plugin without its data"
    );
}

#[test]
fn an_update_merges_the_data_folder_and_keeps_the_users_files() {
    let rig = uhe_rig();
    let catalog = uhe_catalog(&rig);
    let first = rig.run(&rig.plan(&catalog, &[])).unwrap();
    std::fs::write(rig.data.join("Z/Presets/Z/mine.h2p"), b"mine").unwrap();
    std::fs::write(rig.data.join("Z/Presets/Z/Init.h2p"), b"edited").unwrap();
    let second = rig
        .run(&rig.plan(&catalog, std::slice::from_ref(&first)))
        .unwrap();
    assert_eq!(second.files, first.files);
    assert_eq!(second.data_dirs, first.data_dirs);
    assert_eq!(
        std::fs::read(rig.data.join("Z/Presets/Z/mine.h2p")).unwrap(),
        b"mine",
        "the user's own preset survives an update"
    );
    assert_eq!(
        std::fs::read(rig.data.join("Z/Presets/Z/Init.h2p")).unwrap(),
        b"preset v1",
        "a factory file is the new one"
    );
    assert_eq!(names_in(&rig.data), ["Z"], "no .tmp left behind");
}

#[test]
fn uninstall_removes_the_library_and_its_data_folder_once_it_is_empty() {
    let rig = uhe_rig();
    let catalog = uhe_catalog(&rig);
    let record = rig.run(&rig.plan(&catalog, &[])).unwrap();
    std::fs::write(rig.data.join("Other"), b"another product's").unwrap();
    let outcome = uninstall_in(
        &record,
        &[],
        |_, _| false,
        &dirs_for(&rig.target),
        std::slice::from_ref(&rig.data),
    )
    .unwrap();
    assert_eq!(
        outcome.removed,
        [rig.target.join("Z.clap"), rig.data.join("Z")]
    );
    assert!(names_in(&rig.target).is_empty());
    assert_eq!(names_in(&rig.data), ["Other"]);
}

#[test]
fn uninstall_refuses_a_data_folder_outside_the_data_root() {
    let root = TestDir::new("slim-tools");
    let elsewhere = TestDir::new("slim-tools");
    std::fs::create_dir_all(elsewhere.path().join("Z")).unwrap();
    for dir in [
        elsewhere.path().join("Z"),
        root.path().to_path_buf(),
        root.path().join("a/Z"),
        root.path().join(".."),
    ] {
        let mut record = record_in(root.path(), &[]);
        record.data_dirs = vec![dir.clone()];
        let why = uninstall_in(
            &record,
            &[],
            |_, _| false,
            &dirs_for(root.path()),
            &[root.path().to_path_buf()],
        )
        .unwrap_err();
        assert!(why.contains("not a data folder"), "{dir:?}: {why}");
    }
    assert!(elsewhere.path().join("Z").exists());
}

#[test]
fn a_data_folder_entry_needs_its_data_root() {
    let rig = uhe_rig();
    let catalog = uhe_catalog(&rig);
    let mut env = rig.env();
    env.uhe_dir = Err("no home directory found".into());
    let err = plan_install_in(&env, &catalog, "fake", &[], &HashMap::new()).unwrap_err();
    assert_eq!(err, Refusal::NoTargetDir("no home directory found".into()));
}

// ---- a data folder in the data home (Charlatan 3) ---------------------------------------

/// A Charlatan 3 style archive: the library `pre/C3.so` beside the vendor's script and the
/// data folder `pre/presets`, which goes to `<data home>/c3/presets`.
fn xdg_rig() -> Rig {
    Rig::new(|pre| {
        std::fs::write(pre.join("install.sh"), b"#!/bin/sh\nexit 1\n").unwrap();
        std::fs::create_dir_all(pre.join("presets/Factory Pads")).unwrap();
        std::fs::copy(bundled_clap(), pre.join("C3.so")).unwrap();
        std::fs::write(pre.join("presets/Factory Pads/Avalon.bkp"), b"preset").unwrap();
    })
}

fn xdg_catalog(rig: &Rig) -> Validated<Catalog> {
    rig.catalog(|e| {
        set_install(
            e,
            "data",
            json!({"install_to": "XdgData", "under": "c3", "path": "pre/presets"}),
        );
        e["formats"]["clap"]["paths"] = json!(["pre/C3.so"]);
    })
}

// Linux only: the scan loads the library, and Windows will not delete a loaded one.
#[cfg(target_os = "linux")]
#[test]
fn a_library_beside_its_data_folder_is_placed_under_its_own_name() {
    let rig = xdg_rig();
    let catalog = xdg_catalog(&rig);
    let plan = rig.plan(&catalog, &[]);
    assert_eq!(
        plan.data_dir.as_deref(),
        Some(rig.data.join("c3").as_path())
    );
    let record = rig.run(&plan).unwrap();
    assert_eq!(
        record.files,
        [(PluginFormat::Clap, rig.target.join("C3.clap"))]
    );
    assert_eq!(record.data_dirs, [rig.data.join("c3/presets")]);
    assert_eq!(names_in(&rig.target), ["C3.clap"]);
    assert_eq!(
        std::fs::read(rig.data.join("c3/presets/Factory Pads/Avalon.bkp")).unwrap(),
        b"preset"
    );
    let found = crate::clap_host::scan_dirs(
        std::slice::from_ref(&rig.target),
        &crate::plugin_library::ScanSafety::NONE,
    );
    assert!(found.iter().any(|p| p.plugin_id == "com.slimphonic.delay"));

    // The uninstall finds the folder under the catalogue's root for it, and only there.
    let roots = [rig.data.join("c3")];
    let refused = uninstall_in(
        &record,
        &[],
        |_, _| false,
        &dirs_for(&rig.target),
        std::slice::from_ref(&rig.data),
    );
    assert!(
        refused.is_err(),
        "not directly inside ~/.u-he's kind of root"
    );
    uninstall_in(&record, &[], |_, _| false, &dirs_for(&rig.target), &roots).unwrap();
    assert!(names_in(&rig.target).is_empty());
    assert!(!rig.data.join("c3/presets").exists());
}

#[test]
fn the_data_roots_are_the_u_he_folder_and_each_xdg_entry_s_own() {
    let rig = xdg_rig();
    let catalog = xdg_catalog(&rig);
    let roots = data_roots(&catalog);
    let xdg = data_root(super::manifest::InstallTo::XdgData).unwrap();
    assert_eq!(
        roots,
        [
            data_root(super::manifest::InstallTo::UHeData).unwrap(),
            xdg.join("c3")
        ]
    );
}

// ---- the data folder keeps the user's files -------------------------------------------

fn uninstall_uhe(rig: &Rig, record: &Record) -> Result<UninstallOutcome, String> {
    uninstall_in(
        record,
        &[],
        |_, _| false,
        &dirs_for(&rig.target),
        std::slice::from_ref(&rig.data),
    )
}

/// Every file under `dir`, relative to it, sorted.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = format!("{rel}{}", entry.file_name().to_string_lossy());
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), &format!("{name}/"), out);
            } else {
                out.push(name);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, "", &mut out);
    out.sort();
    out
}

/// A pid no process has: above any `pid_max`.
const DEAD_PID: u32 = 0x7fff_fff0;

#[test]
#[cfg(target_os = "linux")]
fn the_record_lists_every_file_the_download_placed() {
    let rig = uhe_rig();
    let record = rig.run(&rig.plan(&uhe_catalog(&rig), &[])).unwrap();
    let mut listed: Vec<String> = record
        .data_files
        .as_ref()
        .unwrap()
        .iter()
        .map(|f| f.path.to_string_lossy().into_owned())
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        [
            "Z/Data/Skins/a [x].png",
            "Z/Presets/Z/Init.h2p",
            "Z/Z.64.so"
        ]
    );
    let files = record.data_files.as_ref().unwrap();
    let init = files.iter().find(|f| f.path.ends_with("Init.h2p")).unwrap();
    assert_eq!(
        init.sha256,
        super::download::sha256_file(&rig.data.join("Z/Presets/Z/Init.h2p")).unwrap()
    );
}

#[test]
fn uninstall_keeps_the_users_files_and_removes_every_vendor_file() {
    let rig = uhe_rig();
    let record = rig.run(&rig.plan(&uhe_catalog(&rig), &[])).unwrap();
    std::fs::create_dir_all(rig.data.join("Z/UserPresets/Mine")).unwrap();
    std::fs::write(rig.data.join("Z/UserPresets/Mine/Pad.h2p"), b"mine").unwrap();
    std::fs::write(rig.data.join("Z/Presets/Z/Lead.h2p"), b"mine too").unwrap();
    // A shipped file the plugin rewrote (a settings file, say): the user's now.
    std::fs::write(rig.data.join("Z/Data/Skins/a [x].png"), b"re-themed").unwrap();

    let outcome = uninstall_uhe(&rig, &record).unwrap();
    assert_eq!(outcome.removed, [rig.target.join("Z.clap")]);
    assert_eq!(
        outcome.kept,
        [KeptFolder {
            dir: rig.data.join("Z"),
            untouched: false
        }]
    );
    assert_eq!(
        tree(&rig.data.join("Z")),
        [
            DATA_MARKER,
            "Data/Skins/a [x].png",
            "Presets/Z/Lead.h2p",
            "UserPresets/Mine/Pad.h2p"
        ]
    );
    assert_eq!(
        read_marker(&rig.data.join("Z")),
        Some(DataMarker::Kept {
            catalog_id: "fake".into(),
            files_listed: true
        })
    );
    assert!(names_in(&rig.target).is_empty());
}

#[test]
fn uninstall_removes_the_folders_its_files_leave_empty_and_no_others() {
    let rig = uhe_rig();
    let record = rig.run(&rig.plan(&uhe_catalog(&rig), &[])).unwrap();
    std::fs::write(rig.data.join("Z/Presets/Z/Lead.h2p"), b"mine").unwrap();
    std::fs::create_dir_all(rig.data.join("Z/Empty/But/Mine")).unwrap();
    uninstall_uhe(&rig, &record).unwrap();
    assert!(!rig.data.join("Z/Data").exists(), "Data/Skins emptied");
    assert!(
        rig.data.join("Z/Empty/But/Mine").is_dir(),
        "the user's own folder"
    );
    assert!(rig.data.join("Z/Presets/Z/Lead.h2p").is_file());
}

#[test]
fn a_reinstall_after_uninstall_finds_the_users_files_again() {
    let rig = uhe_rig();
    let catalog = uhe_catalog(&rig);
    let first = rig.run(&rig.plan(&catalog, &[])).unwrap();
    std::fs::write(rig.data.join("Z/Presets/Z/Lead.h2p"), b"mine").unwrap();
    std::fs::write(rig.data.join("Z/Presets/Z/Init.h2p"), b"my edit").unwrap();
    uninstall_uhe(&rig, &first).unwrap();

    let second = rig.run(&rig.plan(&catalog, &[])).unwrap();
    let z = rig.data.join("Z");
    assert_eq!(
        std::fs::read(z.join("Presets/Z/Lead.h2p")).unwrap(),
        b"mine"
    );
    assert_eq!(
        std::fs::read(z.join("Presets/Z/Init.h2p")).unwrap(),
        b"my edit",
        "a file the user changed is theirs, even at a factory path"
    );
    assert!(z.join("Z.64.so").is_file() && z.join("Data/Skins/a [x].png").is_file());
    assert_eq!(read_marker(&z), None, "the record covers the folder again");
    let listed: Vec<&Path> = second
        .data_files
        .as_ref()
        .unwrap()
        .iter()
        .map(|f| f.path.as_path())
        .collect();
    assert!(listed.contains(&Path::new("Z/Z.64.so")));
    assert!(!listed.contains(&Path::new("Z/Presets/Z/Init.h2p")));
    assert!(!listed.contains(&Path::new("Z/Presets/Z/Lead.h2p")));

    // And the next uninstall still keeps them.
    uninstall_uhe(&rig, &second).unwrap();
    assert_eq!(
        tree(&z),
        [DATA_MARKER, "Presets/Z/Init.h2p", "Presets/Z/Lead.h2p"]
    );
}

#[test]
fn a_kept_folder_of_another_entry_is_still_refused() {
    let rig = uhe_rig();
    std::fs::create_dir_all(rig.data.join("Z")).unwrap();
    std::fs::write(
        rig.data.join("Z").join(DATA_MARKER),
        r#"{"state":"kept","catalog_id":"other","files_listed":true}"#,
    )
    .unwrap();
    let why = rig
        .run(&rig.plan(&uhe_catalog(&rig), &[]))
        .unwrap_err()
        .to_string();
    assert!(why.contains("already exists"), "{why}");
}

#[test]
fn a_new_data_folder_is_marked_until_the_record_is_saved() {
    let rig = uhe_rig();
    let plan = rig.plan(&uhe_catalog(&rig), &[]);
    let record = install(&plan, &Arc::new(AtomicBool::new(false)), &|_| {}).unwrap();
    assert_eq!(
        read_marker(&rig.data.join("Z")),
        Some(DataMarker::Installing {
            catalog_id: "fake".into(),
            pid: std::process::id()
        })
    );
    record_saved(&record);
    assert_eq!(
        names_in(&rig.data.join("Z")),
        ["Data", "Presets", "Z.64.so"]
    );
}

#[test]
fn a_record_that_could_not_be_saved_keeps_its_data_folder_through_the_next_sweep() {
    let rig = uhe_rig();
    let plan = rig.plan(&uhe_catalog(&rig), &[]);
    let record = install(&plan, &Arc::new(AtomicBool::new(false)), &|_| {}).unwrap();
    record_unsaved(&record);
    assert!(matches!(
        read_marker(&rig.data.join("Z")),
        Some(DataMarker::Kept { .. })
    ));
    // A later launch, whose pid differs from the installer's, finds no record for it.
    sweep_orphaned_data(&rig.data, &[]);
    assert!(rig.data.join("Z/Presets").exists());
}

#[test]
fn a_failed_install_takes_its_new_data_folder_with_it() {
    let rig = Rig::new(|pre| {
        let z = pre.join("Z");
        std::fs::create_dir_all(z.join("Presets")).unwrap();
        std::fs::write(z.join("Z.64.so"), b"not a library").unwrap();
        std::fs::write(z.join("Presets/Init.h2p"), b"preset").unwrap();
    });
    let why = rig
        .run(&rig.plan(&uhe_catalog(&rig), &[]))
        .unwrap_err()
        .to_string();
    assert!(why.contains("no usable plugin"), "{why}");
    assert!(names_in(&rig.data).is_empty(), "{:?}", names_in(&rig.data));
}

/// The folder an install leaves when its process dies after placing it.
fn orphan(rig: &Rig, pid: u32) -> PathBuf {
    let z = rig.data.join("Z");
    std::fs::create_dir_all(z.join("Presets/Z")).unwrap();
    std::fs::write(z.join("Presets/Z/Init.h2p"), b"half").unwrap();
    std::fs::write(
        z.join(DATA_MARKER),
        format!(r#"{{"state":"installing","catalog_id":"fake","pid":{pid}}}"#),
    )
    .unwrap();
    z
}

#[test]
fn an_interrupted_install_leaves_no_folder_that_blocks_a_reinstall() {
    let rig = uhe_rig();
    let z = orphan(&rig, DEAD_PID);
    let record = rig.run(&rig.plan(&uhe_catalog(&rig), &[])).unwrap();
    assert_eq!(record.data_dirs, std::slice::from_ref(&z));
    assert_eq!(
        std::fs::read(z.join("Presets/Z/Init.h2p")).unwrap(),
        b"preset v1"
    );
    assert_eq!(read_marker(&z), None);
}

#[cfg(target_os = "linux")]
#[test]
fn the_start_up_sweep_removes_orphans_only() {
    let rig = uhe_rig();
    let dead = orphan(&rig, DEAD_PID);
    let live = rig.data.join("Live");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::write(
        live.join(DATA_MARKER),
        format!(
            r#"{{"state":"installing","catalog_id":"x","pid":{}}}"#,
            std::os::unix::process::parent_id()
        ),
    )
    .unwrap();
    let vendor = rig.data.join("Vendor");
    std::fs::create_dir_all(&vendor).unwrap();
    let kept = rig.data.join("Kept");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(
        kept.join(DATA_MARKER),
        r#"{"state":"kept","catalog_id":"x","files_listed":true}"#,
    )
    .unwrap();
    let recorded = rig.data.join("Recorded");
    std::fs::create_dir_all(&recorded).unwrap();
    std::fs::write(
        recorded.join(DATA_MARKER),
        format!(r#"{{"state":"installing","catalog_id":"y","pid":{DEAD_PID}}}"#),
    )
    .unwrap();
    // A link to an orphan-looking folder elsewhere is never followed.
    let elsewhere = TestDir::new("slim-tools");
    let target = elsewhere.path().join("T");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(
        target.join(DATA_MARKER),
        format!(r#"{{"state":"installing","catalog_id":"z","pid":{DEAD_PID}}}"#),
    )
    .unwrap();
    std::os::unix::fs::symlink(&target, rig.data.join("Link")).unwrap();

    sweep_orphaned_data(&rig.data, std::slice::from_ref(&recorded));
    assert!(!dead.exists());
    assert!(read_marker(&live).is_some(), "its install is still running");
    assert!(vendor.is_dir() && kept.join(DATA_MARKER).is_file());
    assert!(recorded.is_dir() && read_marker(&recorded).is_none());
    assert!(target.join(DATA_MARKER).is_file());
}

#[test]
fn an_old_record_without_a_file_list_keeps_the_whole_folder() {
    let old: Record = serde_json::from_str(
        r#"{"catalog_id":"fake","version":"1","files":[],"installed_at":0,
            "data_dirs":["/x/.u-he/Z"]}"#,
    )
    .unwrap();
    assert_eq!(old.data_files, None);

    let rig = uhe_rig();
    let catalog = uhe_catalog(&rig);
    let mut record = rig.run(&rig.plan(&catalog, &[])).unwrap();
    record.data_files = None;
    std::fs::write(rig.data.join("Z/Presets/Z/Lead.h2p"), b"mine").unwrap();
    let outcome = uninstall_uhe(&rig, &record).unwrap();
    assert_eq!(outcome.removed, [rig.target.join("Z.clap")]);
    assert_eq!(
        outcome.kept,
        [KeptFolder {
            dir: rig.data.join("Z"),
            untouched: true
        }]
    );
    assert!(rig.data.join("Z/Z.64.so").is_file(), "nothing removed");
    assert_eq!(
        read_marker(&rig.data.join("Z")),
        Some(DataMarker::Kept {
            catalog_id: "fake".into(),
            files_listed: false
        })
    );

    // A reinstall takes the folder back, replacing as an old-style update did.
    std::fs::write(rig.data.join("Z/Presets/Z/Init.h2p"), b"stale").unwrap();
    rig.run(&rig.plan(&catalog, &[])).unwrap();
    assert_eq!(
        std::fs::read(rig.data.join("Z/Presets/Z/Init.h2p")).unwrap(),
        b"preset v1"
    );
    assert_eq!(
        std::fs::read(rig.data.join("Z/Presets/Z/Lead.h2p")).unwrap(),
        b"mine"
    );
}

#[test]
fn an_update_from_an_old_record_lists_its_files() {
    let rig = uhe_rig();
    let catalog = uhe_catalog(&rig);
    let mut first = rig.run(&rig.plan(&catalog, &[])).unwrap();
    first.data_files = None;
    std::fs::write(rig.data.join("Z/Presets/Z/Lead.h2p"), b"mine").unwrap();
    let second = rig
        .run(&rig.plan(&catalog, std::slice::from_ref(&first)))
        .unwrap();
    assert_eq!(second.data_files.as_ref().map(Vec::len), Some(3));
    uninstall_uhe(&rig, &second).unwrap();
    assert_eq!(
        tree(&rig.data.join("Z")),
        [DATA_MARKER, "Presets/Z/Lead.h2p"]
    );
}

#[test]
fn uninstall_refuses_a_data_file_outside_its_folder() {
    let rig = uhe_rig();
    let record = rig.run(&rig.plan(&uhe_catalog(&rig), &[])).unwrap();
    std::fs::write(rig.data.join("Other"), b"another product's").unwrap();
    for bad in [
        "../escape",
        "/etc/passwd",
        "Z/../Other",
        "Other",
        "Y/file",
        "Z",
        "Z/.slimphonic-install.json",
    ] {
        let mut edited = record.clone();
        edited.data_files.as_mut().unwrap().push(DataFile {
            path: PathBuf::from(bad),
            sha256: "0".repeat(64),
        });
        let why = uninstall_uhe(&rig, &edited).unwrap_err();
        assert!(why.contains("nothing was touched"), "{bad}: {why}");
    }
    assert!(
        rig.target.join("Z.clap").is_file(),
        "refused before anything"
    );
    assert!(rig.data.join("Z/Z.64.so").is_file());
    assert!(rig.data.join("Other").is_file());
}

#[cfg(target_os = "linux")]
#[test]
fn uninstall_never_follows_a_link_in_the_data_folder() {
    let rig = uhe_rig();
    let record = rig.run(&rig.plan(&uhe_catalog(&rig), &[])).unwrap();
    let z = rig.data.join("Z");
    // The same bytes elsewhere, reached through a linked folder and a linked file.
    let elsewhere = TestDir::new("slim-tools");
    let presets = elsewhere.path().join("Presets/Z");
    std::fs::create_dir_all(&presets).unwrap();
    std::fs::copy(z.join("Presets/Z/Init.h2p"), presets.join("Init.h2p")).unwrap();
    std::fs::copy(z.join("Z.64.so"), elsewhere.path().join("Z.64.so")).unwrap();
    std::fs::remove_dir_all(z.join("Presets")).unwrap();
    std::os::unix::fs::symlink(elsewhere.path().join("Presets"), z.join("Presets")).unwrap();
    std::fs::remove_file(z.join("Z.64.so")).unwrap();
    std::os::unix::fs::symlink(elsewhere.path().join("Z.64.so"), z.join("Z.64.so")).unwrap();

    let outcome = uninstall_uhe(&rig, &record).unwrap();
    assert!(presets.join("Init.h2p").is_file());
    assert!(elsewhere.path().join("Z.64.so").is_file());
    assert_eq!(outcome.kept.len(), 1);
    assert!(std::fs::symlink_metadata(z.join("Presets"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(!z.join("Data").exists(), "the real files still went");
}

#[cfg(target_os = "linux")]
#[test]
fn uninstall_leaves_a_linked_data_folder_alone() {
    let rig = uhe_rig();
    let record = rig.run(&rig.plan(&uhe_catalog(&rig), &[])).unwrap();
    let elsewhere = TestDir::new("slim-tools");
    let moved = elsewhere.path().join("Z");
    std::fs::rename(rig.data.join("Z"), &moved).unwrap();
    std::os::unix::fs::symlink(&moved, rig.data.join("Z")).unwrap();
    let outcome = uninstall_uhe(&rig, &record).unwrap();
    assert_eq!(outcome.kept.len(), 1);
    assert!(moved.join("Z.64.so").is_file());
    assert!(moved.join("Presets/Z/Init.h2p").is_file());
}

#[test]
fn a_download_carrying_the_marker_name_is_refused() {
    let rig = Rig::new(|pre| {
        let z = pre.join("Z");
        std::fs::create_dir_all(&z).unwrap();
        std::fs::copy(bundled_clap(), z.join("Z.64.so")).unwrap();
        std::fs::write(
            z.join(DATA_MARKER),
            r#"{"state":"kept","catalog_id":"fake","files_listed":false}"#,
        )
        .unwrap();
    });
    let why = rig
        .run(&rig.plan(&uhe_catalog(&rig), &[]))
        .unwrap_err()
        .to_string();
    assert!(why.contains(DATA_MARKER), "{why}");
    assert!(names_in(&rig.data).is_empty());
}

#[test]
#[cfg(target_os = "linux")]
fn the_data_folder_follows_the_passwd_home_not_home() {
    let passwd = PathBuf::from("/home/real");
    let env = PathBuf::from("/tmp/redirected");
    assert_eq!(
        plugin_home(Some(passwd.clone()), Some(env.clone())),
        Some(passwd)
    );
    assert_eq!(plugin_home(None, Some(env.clone())), Some(env.clone()));
    assert_eq!(
        plugin_home(Some(PathBuf::from("relative")), Some(env.clone())),
        Some(env)
    );
    assert_eq!(plugin_home(None, None), None);
    let home = passwd_home().expect("this user has a passwd entry");
    assert!(home.is_absolute());
    assert_eq!(
        data_root(super::manifest::InstallTo::UHeData).unwrap(),
        home.join(".u-he")
    );
}

// ---- uninstall, sweep, cache ----------------------------------------------------------

fn record_in(dir: &Path, names: &[&str]) -> Record {
    Record {
        catalog_id: "fake".into(),
        version: "1".into(),
        files: names
            .iter()
            .map(|n| (PluginFormat::Clap, dir.join(n)))
            .collect(),
        installed_at: 0,
        data_dirs: Vec::new(),
        data_files: None,
        content: None,
    }
}

fn dirs_for(dir: &Path) -> Vec<(PluginFormat, Option<PathBuf>)> {
    vec![
        (PluginFormat::Clap, Some(dir.to_path_buf())),
        (PluginFormat::Vst3, None),
    ]
}

#[test]
fn uninstall_removes_exactly_the_recorded_files() {
    let dir = TestDir::new("slim-tools");
    std::fs::write(dir.path().join("A.clap"), b"a").unwrap();
    std::fs::write(dir.path().join("libA.so"), b"l").unwrap();
    std::fs::write(dir.path().join("Other.clap"), b"o").unwrap();
    std::fs::create_dir_all(dir.path().join("B.clap")).unwrap();
    std::fs::write(dir.path().join("B.clap/B.clap"), b"b").unwrap();
    let record = record_in(dir.path(), &["A.clap", "libA.so", "B.clap", "Gone.clap"]);
    let outcome = uninstall_in(&record, &[], |_, _| false, &dirs_for(dir.path()), &[]).unwrap();
    assert_eq!(outcome.removed.len(), 4);
    assert!(!outcome.unloads_at_restart);
    assert_eq!(names_in(dir.path()), ["Other.clap"]);
}

#[test]
fn uninstall_refuses_while_a_recorded_file_is_in_use() {
    let dir = TestDir::new("slim-tools");
    std::fs::write(dir.path().join("A.clap"), b"a").unwrap();
    std::fs::write(dir.path().join("libA.so"), b"l").unwrap();
    let record = record_in(dir.path(), &["libA.so", "A.clap"]);
    let in_use = [dir.path().join("A.clap")];
    let why = uninstall_in(&record, &in_use, |_, _| false, &dirs_for(dir.path()), &[]).unwrap_err();
    assert!(why.contains("A.clap"), "{why}");
    assert_eq!(
        names_in(dir.path()),
        ["A.clap", "libA.so"],
        "nothing was removed"
    );
}

#[test]
fn uninstall_reports_that_a_loaded_library_unloads_at_restart() {
    let dir = TestDir::new("slim-tools");
    std::fs::write(dir.path().join("A.clap"), b"a").unwrap();
    let record = record_in(dir.path(), &["A.clap"]);
    let outcome = uninstall_in(&record, &[], |_, _| true, &dirs_for(dir.path()), &[]).unwrap();
    assert!(outcome.unloads_at_restart);
}

#[test]
fn uninstall_never_touches_a_path_outside_the_install_folder() {
    let dir = TestDir::new("slim-tools");
    let other = TestDir::new("slim-tools");
    std::fs::write(other.path().join("precious"), b"p").unwrap();
    let record = record_in(other.path(), &["precious"]);
    let why = uninstall_in(&record, &[], |_, _| false, &dirs_for(dir.path()), &[]).unwrap_err();
    assert!(why.contains("not in an install folder"), "{why}");
    assert!(other.path().join("precious").exists());
}

#[test]
fn leftover_names_are_recognised_strictly() {
    assert_eq!(leftover_pid("Fake.clap.123.tmp"), Some(123));
    assert_eq!(leftover_pid("a.b.4567.tmp"), Some(4567));
    assert_eq!(leftover_pid("Fake.clap.tmp"), None);
    assert_eq!(leftover_pid("Fake.clap.12x.tmp"), None);
    assert_eq!(leftover_pid("Fake.clap"), None);
    assert_eq!(leftover_pid(".123.tmp"), None);
}

#[test]
fn sweep_removes_our_dead_leftovers_and_nothing_else() {
    let dir = TestDir::new("slim-tools");
    let dead = "Fake.clap.4000000000.tmp";
    std::fs::write(dir.path().join(dead), b"x").unwrap();
    std::fs::create_dir_all(dir.path().join("B.vst3.4000000000.tmp/inner")).unwrap();
    std::fs::write(dir.path().join("keep.tmp"), b"x").unwrap();
    std::fs::write(dir.path().join("Real.clap"), b"x").unwrap();
    let alive = format!("Live.clap.{}.tmp", std::process::id());
    std::fs::write(dir.path().join(&alive), b"x").unwrap();
    sweep_leftovers(
        &[dir.path().to_path_buf(), PathBuf::from("/nonexistent")],
        &[],
    );
    assert_eq!(names_in(dir.path()), ["Real.clap", "keep.tmp"]);
}

#[test]
fn sweep_in_a_data_root_takes_dead_staging_folders_not_files() {
    let root = TestDir::new("slim-tools");
    std::fs::create_dir_all(root.path().join("Presets.4000000000.tmp/inner")).unwrap();
    std::fs::write(root.path().join("notes.4000000000.tmp"), b"x").unwrap();
    sweep_leftovers(&[], &[root.path().to_path_buf()]);
    assert_eq!(names_in(root.path()), ["notes.4000000000.tmp"]);
}

#[test]
fn the_archive_cache_evicts_oldest_first_and_never_the_current_one() {
    let cache = TestDir::new("slim-tools");
    let make = |id: &str, name: &str, len: usize, age_secs: u64| {
        let dir = cache.path().join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, vec![0u8; len]).unwrap();
        let mtime = std::time::SystemTime::now() - Duration::from_secs(age_secs);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        path
    };
    let oldest = make("a", "a.tgz", 400, 300);
    let middle = make("b", "b.tgz", 400, 200);
    let current = make("c", "c.tgz", 400, 500);
    let part = make("d", "d.tgz.part", 400, 900);
    let orphan = make("e", "e.tgz.part", 10, 3 * 24 * 3600);
    evict_cache(cache.path(), &current, 900);
    assert!(!oldest.exists(), "the oldest other archive goes first");
    assert!(middle.exists());
    assert!(current.exists(), "the archive just used stays however old");
    assert!(part.exists(), "partials are not cache");
    assert!(
        !orphan.exists(),
        "a partial untouched for days is an orphan"
    );
    evict_cache(cache.path(), &current, 0);
    assert!(!middle.exists());
    assert!(current.exists());
}

#[test]
fn asset_names_are_filesystem_safe() {
    assert_eq!(
        asset_name("https://github.com/a/b/c/Fake-1.2.tar.gz"),
        "Fake-1.2.tar.gz"
    );
    assert_eq!(
        asset_name("https://github.com/a/b/x%20y.zip?raw=1"),
        "x_20y.zip"
    );
    assert_eq!(asset_name("https://github.com/a/b/"), "download");
    assert_eq!(asset_name("https://github.com/a/..hidden"), "hidden");
}

// ---- live -----------------------------------------------------------------------------

/// Downloads the real Dragonfly Reverb release from GitHub into a temp folder, probes it and
/// installs it. Needs network access and the real `curl` and `tar`:
/// `cargo test live_dragonfly -- --ignored --nocapture`.
#[test]
#[ignore]
fn live_dragonfly_reverb_installs_from_the_embedded_catalogue() {
    let mut warnings = crate::load_safety::LoadWarnings::default();
    let catalog = Catalog::embedded(&mut warnings);
    let tmp = TestDir::new("slim-tools");
    let mut env = PlanEnv::real().unwrap();
    env.set_target_dir(PluginFormat::Clap, Ok(tmp.path().join("clap")));
    env.cache_dir = tmp.path().join("cache");
    let plan = plan_install_in(&env, &catalog, "dragonfly-reverb", &[], &HashMap::new()).unwrap();
    let record = install(&plan, &Arc::new(AtomicBool::new(false)), &|step| {
        if !matches!(step, Step::Downloading { .. }) {
            eprintln!("{step:?}");
        }
    })
    .unwrap();
    eprintln!("{record:?}");
    assert_eq!(record.files.len(), 4);
    let found = crate::clap_host::scan_dirs(
        &[tmp.path().join("clap")],
        &crate::plugin_library::ScanSafety::NONE,
    );
    assert!(found.len() >= 4, "{} plugins", found.len());
}

/// Downloads the real Firefly Synth 2 release into a temp folder, installs it (a `.clap`
/// bundle with its binary under `Contents/x86_64-linux/`), finds it with the scan and plays a
/// note through it. Needs network access and the real `curl` and `unzip`:
/// `cargo test live_firefly -- --ignored --nocapture`.
#[test]
#[ignore]
fn live_firefly_synth_2_installs_and_plays_from_the_embedded_catalogue() {
    let mut warnings = crate::load_safety::LoadWarnings::default();
    let catalog = Catalog::embedded(&mut warnings);
    let tmp = TestDir::new("slim-tools");
    let mut env = PlanEnv::real().unwrap();
    env.set_target_dir(PluginFormat::Clap, Ok(tmp.path().join("clap")));
    env.cache_dir = tmp.path().join("cache");
    let plan = plan_install_in(&env, &catalog, "firefly-synth-2", &[], &HashMap::new()).unwrap();
    let record = install(&plan, &Arc::new(AtomicBool::new(false)), &|step| {
        if !matches!(step, Step::Downloading { .. }) {
            eprintln!("{step:?}");
        }
    })
    .unwrap();
    eprintln!("{record:?}");
    assert!(tmp
        .path()
        .join("clap/FireflySynth2.clap/Contents/x86_64-linux/FireflySynth2.clap")
        .is_file());
    let found = crate::clap_host::scan_dirs(
        &[tmp.path().join("clap")],
        &crate::plugin_library::ScanSafety::NONE,
    );
    let info = found
        .iter()
        .find(|p| p.plugin_id == "754068B351A04DB4813B58D562BDFC1F")
        .expect("the scan finds Firefly Synth 2");
    assert_eq!(info.kind(), crate::HostedKind::Instrument);
    let (mut synth, _) = crate::clap_host::instantiate_instrument(info, 48_000, 512).unwrap();
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        ..Default::default()
    };
    synth.note_on(60, 100);
    let mut peak = 0.0f32;
    for _ in 0..40 {
        let mut block = vec![0.0f32; 512 * 2];
        synth.render(&mut block, 2, 48_000, 1.0, 1.0, &transport);
        assert!(block.iter().all(|s| s.is_finite()));
        peak = block.iter().fold(peak, |p, s| p.max(s.abs()));
    }
    synth.note_off(60);
    eprintln!("Firefly Synth 2 peak over 40 blocks: {peak}");
    assert!(peak > 1e-3, "a held note sounds");
}

/// Downloads the real TeAr release through the app's own install path into a temp plugin
/// folder (download, sha256 check, unpack, probe in a child, place), then scans it: one CLAP
/// file, a MIDI effect by its features and by the catalogue. Needs network access and the real
/// `curl` and `unzip`: `cargo test live_tear -- --ignored --nocapture`.
#[test]
#[ignore]
fn live_tear_installs_from_the_embedded_catalogue_as_a_midi_effect() {
    crate::settings::with_temp_config_home(|| {
        let mut warnings = crate::load_safety::LoadWarnings::default();
        let catalog = Catalog::embedded(&mut warnings);
        let tmp = TestDir::new("slim-tools");
        let mut env = PlanEnv::real().unwrap();
        for format in PluginFormat::catalogue_formats() {
            env.set_target_dir(format, Ok(tmp.path().join(format!("{format:?}"))));
        }
        let clap_dir = tmp.path().join(format!("{:?}", PluginFormat::Clap));
        env.cache_dir = tmp.path().join("cache");
        let plan = plan_install_in(&env, &catalog, "tear", &[], &HashMap::new()).unwrap();
        let steps = Mutex::new(Vec::new());
        let record = install(&plan, &Arc::new(AtomicBool::new(false)), &|step| {
            if !matches!(step, Step::Downloading { .. }) {
                eprintln!("{step:?}");
                steps.lock().unwrap().push(format!("{step:?}"));
            }
        })
        .unwrap();
        eprintln!("{record:?}");
        assert!(steps.lock().unwrap().iter().any(|s| s == "Probing"));
        assert_eq!(
            record.files,
            [(PluginFormat::Clap, clap_dir.join("TeAr.clap"))]
        );
        let found =
            crate::clap_host::scan_dirs(&[clap_dir], &crate::plugin_library::ScanSafety::NONE);
        let info = found
            .into_iter()
            .find(|p| p.plugin_id == "com.fx-mechanics.TeAr")
            .expect("the scan finds TeAr");
        assert_eq!(
            info.kind(),
            crate::HostedKind::MidiEffect,
            "by its features"
        );
        let prefs = crate::plugin_prefs::PluginPrefs::from_catalog(&catalog);
        let any = crate::AnyPluginInfo::from_arc(Arc::new(info));
        assert_eq!(prefs.kind_of(&any), crate::HostedKind::MidiEffect);
        eprintln!("TeAr installed, probed and listed as a MIDI effect");
    });
}

/// Downloads the real LibreArp build from its GitLab job artefact through the app's own
/// install path into a temp plugin folder (download, sha256 check, unpack, probe in a child,
/// place), then scans it: one VST3 bundle, an instrument by its own categories and a MIDI
/// effect by the catalogue. Needs network access and the real `curl` and `tar`:
/// `cargo test live_librearp -- --ignored --nocapture`.
#[test]
#[ignore]
fn live_librearp_installs_from_gitlab_as_a_midi_effect() {
    crate::settings::with_temp_config_home(|| {
        let mut warnings = crate::load_safety::LoadWarnings::default();
        let catalog = Catalog::embedded(&mut warnings);
        let tmp = TestDir::new("slim-tools");
        let mut env = PlanEnv::real().unwrap();
        for format in PluginFormat::catalogue_formats() {
            env.set_target_dir(format, Ok(tmp.path().join(format!("{format:?}"))));
        }
        let vst3_dir = tmp.path().join(format!("{:?}", PluginFormat::Vst3));
        env.cache_dir = tmp.path().join("cache");
        let plan = plan_install_in(&env, &catalog, "librearp", &[], &HashMap::new()).unwrap();
        let steps = Mutex::new(Vec::new());
        let record = install(&plan, &Arc::new(AtomicBool::new(false)), &|step| {
            if !matches!(step, Step::Downloading { .. }) {
                eprintln!("{step:?}");
                steps.lock().unwrap().push(format!("{step:?}"));
            }
        })
        .unwrap();
        eprintln!("{record:?}");
        assert!(steps.lock().unwrap().iter().any(|s| s == "Probing"));
        assert_eq!(
            record.files,
            [(PluginFormat::Vst3, vst3_dir.join("LibreArp.vst3"))]
        );
        let found =
            crate::vst3_host::scan_dirs(&[vst3_dir], &crate::plugin_library::ScanSafety::NONE);
        let info = found
            .into_iter()
            .find(|p| {
                crate::plugin_key::vst3_class_id_hex(&p.class_id)
                    == "abcdef019182faeb4c6172784c617278"
            })
            .expect("the scan finds LibreArp");
        assert!(info.is_instrument, "an instrument by its own categories");
        let prefs = crate::plugin_prefs::PluginPrefs::from_catalog(&catalog);
        let any = crate::AnyPluginInfo::from_arc(Arc::new(info));
        assert_eq!(prefs.kind_of(&any), crate::HostedKind::MidiEffect);
        eprintln!("LibreArp installed from gitlab.com, probed and listed as a MIDI effect");
    });
}

// ---- bundle directories -----------------------------------------------------------------

/// A rig whose `tar` logs each call's arguments and then runs the real one.
fn rig_with_logging_tar(layout: impl FnOnce(&Path), log: &Path) -> Rig {
    let mut rig = Rig::new(layout);
    let fakes = std::mem::replace(&mut rig.fakes, FakeTools::new());
    rig.fakes = fakes.script(
        Tool::Tar,
        &format!(
            "echo \"$*\" >> '{}'\nexec /usr/bin/tar \"$@\"",
            log.display()
        ),
    );
    rig
}

fn bundle_layout(pre: &Path) {
    let bundle = pre.join("Fake.clap");
    std::fs::create_dir_all(bundle.join("res/presets")).unwrap();
    std::fs::copy(bundled_clap(), bundle.join("Fake.clap")).unwrap();
    std::fs::write(bundle.join("res/presets/a [b] ?.milk"), b"preset").unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn a_bundle_directory_hit_is_extracted_by_its_directory_name_alone() {
    let log_dir = TestDir::new("slim-tools");
    let log = log_dir.path().join("log");
    let rig = rig_with_logging_tar(bundle_layout, &log);
    let catalog = rig.catalog(|_| {});
    rig.run(&rig.plan(&catalog, &[])).unwrap();
    let milk = rig.target.join("Fake.clap/res/presets/a [b] ?.milk");
    assert_eq!(std::fs::read(milk).unwrap(), b"preset");
    let logged = std::fs::read_to_string(&log).unwrap();
    let extraction = logged.lines().find(|l| l.starts_with("-xf")).unwrap();
    assert!(extraction.ends_with(" -- pre/Fake.clap"), "{extraction}");
    assert!(!extraction.contains("milk"), "{extraction}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_symlink_inside_a_bundle_directory_still_refuses_the_install() {
    let rig = Rig::new(|pre| {
        bundle_layout(pre);
        std::os::unix::fs::symlink("/etc/hostname", pre.join("Fake.clap/res/evil")).unwrap();
    });
    let catalog = rig.catalog(|_| {});
    let why = rig.run(&rig.plan(&catalog, &[])).unwrap_err().to_string();
    assert!(why.contains("link or device"), "{why}");
    assert!(names_in(&rig.target).is_empty());
}

/// A ZIP goes through this system's own tool (`unzip`, Windows' `tar`) to an installed plugin.
#[test]
fn a_zip_installs_its_plugin_and_nothing_beside_it() {
    let rig = Rig::new(|_| {});
    let clap = std::fs::read(bundled_clap()).unwrap();
    let zip = super::tools_tests::zip_bytes(&[
        ("pre/Fake.clap/Fake.clap", &clap, 0o100755),
        ("pre/Fake.clap/res/a [b] é.milk", b"preset", 0o100644),
        ("pre/readme.txt", b"no", 0o100644),
    ]);
    let archive = rig.cache.join("fake/fake.zip");
    std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
    std::fs::write(&archive, &zip).unwrap();
    let catalog = rig.catalog(|e| {
        set_install(e, "url", json!(URL.replace(".tar.gz", ".zip")));
        set_install(e, "archive", json!("zip"));
        set_install(e, "sha256", json!(sha_of(&archive)));
        set_install(e, "size_bytes", json!(zip.len()));
    });
    rig.run(&rig.plan(&catalog, &[])).unwrap();
    assert_eq!(names_in(&rig.target), ["Fake.clap"]);
    let bundle = rig.target.join("Fake.clap");
    assert_eq!(std::fs::read(bundle.join("Fake.clap")).unwrap(), clap);
    assert_eq!(names_in(&bundle.join("res")), ["a [b] é.milk"]);
}

/// A bundle with its binary in `Contents/x86_64-linux/` (Firefly Synth 2's layout) is probed
/// through that binary, installed whole, and found by the scan.
#[cfg(target_os = "linux")]
#[test]
fn a_bundle_with_its_binary_under_contents_installs_and_scans() {
    let rig = Rig::new(|pre| {
        let inner = pre.join("Fake.clap/Contents/x86_64-linux");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::create_dir_all(pre.join("Fake.clap/Contents/Resources")).unwrap();
        std::fs::copy(bundled_clap(), inner.join("Fake.clap")).unwrap();
        std::fs::write(pre.join("Fake.clap/Contents/Resources/theme.json"), b"{}").unwrap();
    });
    let catalog = rig.catalog(|_| {});
    rig.run(&rig.plan(&catalog, &[])).unwrap();
    assert!(rig
        .target
        .join("Fake.clap/Contents/x86_64-linux/Fake.clap")
        .is_file());
    let found = crate::clap_host::scan_dirs(
        std::slice::from_ref(&rig.target),
        &crate::plugin_library::ScanSafety::NONE,
    );
    assert_eq!(
        found.len(),
        1,
        "the bundled Delay, through its nested binary"
    );
}

/// Installs the real DPF-Plugins release from a copy of the cached download (no network):
/// `ProM.clap` is a bundle holding thousands of presets, some with `[ ]` in their names.
/// `cargo test live_dpf -- --ignored --nocapture`.
#[test]
#[ignore]
fn live_dpf_plugins_installs_from_the_embedded_catalogue() {
    let cached = Path::new(&std::env::var_os("HOME").unwrap())
        .join(".local/share/slimphonic/web/dpf-plugins/DPF-Plugins-v1.7-linux-x86_64.tar.xz");
    assert!(cached.is_file(), "{} is missing", cached.display());
    let mut warnings = crate::load_safety::LoadWarnings::default();
    let catalog = Catalog::embedded(&mut warnings);
    let tmp = TestDir::new("slim-tools");
    let mut env = PlanEnv::real().unwrap();
    env.set_target_dir(PluginFormat::Clap, Ok(tmp.path().join("clap")));
    env.cache_dir = tmp.path().join("cache");
    let plan = plan_install_in(&env, &catalog, "dpf-plugins", &[], &HashMap::new()).unwrap();
    std::fs::create_dir_all(&plan.work_dir).unwrap();
    std::fs::copy(&cached, plan.work_dir.join(cached.file_name().unwrap())).unwrap();
    let record = install(&plan, &Arc::new(AtomicBool::new(false)), &|step| {
        if !matches!(step, Step::Downloading { .. }) {
            eprintln!("{step:?}");
        }
    })
    .unwrap();
    eprintln!("{} files", record.files.len());
    assert!(tmp.path().join("clap/ProM.clap").is_dir());
    let found = crate::clap_host::scan_dirs(
        &[tmp.path().join("clap")],
        &crate::plugin_library::ScanSafety::NONE,
    );
    assert!(found.len() >= 10, "{} plugins", found.len());
}

/// Every archive the embedded catalogue installs from, downloaded and read the way an install
/// reads it, never extracted: the sha256 checked, the members listed by the same tool and
/// flags, then `safe_members` with the entry's globs for the format it installs (and for its
/// other format too, if it lists one). Prints one line per entry, naming any member with a `\`
/// (refused outright, `unzip` reads it as a separator) and any refusal; fails if an entry
/// cannot be fetched or its installed format is refused (the other format's refusal is only
/// printed: nothing installs it). Each download goes into a new, empty
/// `$SLIMPHONIC_CATALOG_CHECK_DIR/<catalog_id>/`, removed once read (about 2.4 GB in all,
/// one at a time). Needs network access, `curl`, `tar`, `unzip`, `ar` and `7z`:
/// `SLIMPHONIC_CATALOG_CHECK_DIR=<dir> cargo test live_every_catalogue_archive -- --ignored
/// --nocapture`.
#[test]
#[ignore]
fn live_every_catalogue_archive_lists_safely() {
    let Some(root) = std::env::var_os("SLIMPHONIC_CATALOG_CHECK_DIR").map(PathBuf::from) else {
        panic!("set SLIMPHONIC_CATALOG_CHECK_DIR to a folder for the downloads");
    };
    let mut warnings = crate::load_safety::LoadWarnings::default();
    let catalog = Catalog::embedded(&mut warnings);
    let ctx = ToolCtx::new(Arc::new(AtomicBool::new(false)));
    let mut problems = Vec::new();
    for entry in &catalog.plugins {
        let Some(install) = entry.host_install() else {
            continue;
        };
        let (Some(url), Some(sha256), Some(size)) =
            (&install.url, &install.sha256, install.size_bytes)
        else {
            continue;
        };
        if install.archive == manifest::Archive::None {
            continue;
        }
        let id = &entry.catalog_id;
        let dir = root.join(id);
        assert!(!dir.exists(), "{} exists already", dir.display());
        std::fs::create_dir_all(&dir).unwrap();
        let archive_path = dir.join(asset_name(url));
        let result = (|| -> Result<String, String> {
            download::download(
                &ctx,
                &Download {
                    url,
                    dest: &archive_path,
                    size_bytes: size,
                    hosts: Some(install.kind.asset_hosts()),
                },
                &|_| {},
            )
            .map_err(|e| format!("download: {e:?}"))?;
            download::verify_sha256(&archive_path, sha256, entry.rolling_tag)?;
            let scratch = dir.join("deb");
            let archive_ref = super::archive::ArchiveRef {
                path: &archive_path,
                kind: install.archive,
                scratch: &scratch,
            };
            let members = super::archive::list_members(&ctx, &archive_ref)?;
            let backslashed: Vec<&str> = members
                .iter()
                .filter(|m| m.path.contains('\\'))
                .map(|m| m.path.as_str())
                .collect();
            if !backslashed.is_empty() {
                return Err(format!(
                    "{} member(s) with a backslash, e.g. {:?}",
                    backslashed.len(),
                    &backslashed[..backslashed.len().min(3)]
                ));
            }
            let chosen = PluginFormat::chosen_for(entry);
            let mut kept = Vec::new();
            for format in [PluginFormat::Clap, PluginFormat::Vst3] {
                let globs = format.globs(entry);
                if globs.is_empty() {
                    continue;
                }
                let safe = super::archive::safe_members(
                    &members,
                    &super::archive::Wanted {
                        plugins: globs,
                        companions: &install.companions,
                        data: install.data.as_ref().map(|d| d.path.as_str()),
                        archive_size: size,
                    },
                );
                kept.push(match (safe, Some(format) == chosen) {
                    (Ok(safe), true) => format!("{format:?} keeps {}", safe.len()),
                    (Ok(safe), false) => {
                        format!("{format:?} keeps {} (not installed)", safe.len())
                    }
                    (Err(e), true) => return Err(format!("{format:?}: {e}")),
                    (Err(e), false) => format!("{format:?} refused (not installed): {e}"),
                });
            }
            Ok(format!("{} members; {}", members.len(), kept.join(", ")))
        })();
        let _ = std::fs::remove_dir_all(&dir);
        match result {
            Ok(line) => eprintln!("[catalogue] {id}: ok, {line}"),
            Err(why) => {
                eprintln!("[catalogue] {id}: PROBLEM: {why}");
                problems.push(format!("{id}: {why}"));
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

// ---- a content pack beside the plugin -----------------------------------------------

const PATCH: &str = "Surge XT/patches_factory/a.fxp";

/// A plugin and two releases of a content pack, shaped as upstream's (`./` names); the fake
/// curl serves them by name, `missing` failing instead.
#[cfg(target_os = "linux")]
fn content_rig(missing: &str) -> Rig {
    Rig::with_curl(
        |pre| {
            std::fs::copy(bundled_clap(), pre.join("Fake.clap")).unwrap();
            let root = pre.parent().unwrap().parent().unwrap();
            for name in ["pack1", "pack2"] {
                let from = root.join(name);
                let data = from.join("Surge Synth Team/SurgeXTData/patches_factory");
                std::fs::create_dir_all(&data).unwrap();
                std::fs::write(data.join("a.fxp"), name).unwrap();
                std::fs::write(from.join("README.txt"), "not placed").unwrap();
                let tar = root.join(format!("{name}.tar.gz"));
                let args: [OsString; 5] = [
                    "-czf".into(),
                    tar.into(),
                    "-C".into(),
                    from.into(),
                    ".".into(),
                ];
                tools::run(Invocation::new(Tool::Tar, args.to_vec())).unwrap();
            }
        },
        |archive| {
            let root = archive.parent().unwrap().display();
            let missing = match missing {
                "" => String::new(),
                name => format!("*{name}*) exit 22;; "),
            };
            format!(
                "case \"$out\" in {missing}*pack*) n=${{out##*/}}; cp '{root}'/\"${{n%.part}}\" \
                 \"$out\";; *) cp '{}' \"$out\";; esac",
                archive.display()
            )
        },
    )
}

#[cfg(target_os = "linux")]
fn pack_path(rig: &Rig, name: &str) -> PathBuf {
    rig._tmp.path().join(format!("{name}.tar.gz"))
}

#[cfg(target_os = "linux")]
fn content_catalog(rig: &Rig, name: &str) -> Validated<Catalog> {
    let pack = pack_path(rig, name);
    rig.catalog(|e| {
        e["content"] = json!({"note": "n", "install_to": "SurgeData",
            "url": format!("https://github.com/a/b/releases/download/1/{name}.tar.gz"),
            "sha256": sha_of(&pack), "size_bytes": std::fs::metadata(&pack).unwrap().len()});
    })
}

#[test]
#[cfg(target_os = "linux")]
fn a_content_pack_is_installed_with_the_plugin_or_neither_is() {
    for missing in ["", "pack1", "fake"] {
        crate::settings::with_temp_config_home(|| {
            let rig = content_rig(missing);
            let catalog = content_catalog(&rig, "pack1");
            let sizes = [
                rig.size,
                std::fs::metadata(pack_path(&rig, "pack1")).unwrap().len(),
            ];
            let sum: u64 = sizes.iter().sum();
            let entry = catalog.entry("fake").unwrap();
            assert_eq!(entry.download_bytes(true), Some(sum));
            assert_eq!(entry.download_bytes(false), Some(sizes[0]));
            let mut env = rig.env();
            env.free_bytes = |_| 0;
            let refused = plan_install_in(&env, &catalog, "fake", &[], &HashMap::new());
            let needs = sizes[0] * FREE_SPACE_FACTOR + sizes[1] * CONTENT_SPACE_FACTOR;
            assert_eq!(refused.unwrap_err(), Refusal::NoSpace { needs, have: 0 });

            let totals = Mutex::new(Vec::new());
            let plan = rig.plan(&catalog, &[]);
            let result = install(&plan, &Arc::new(AtomicBool::new(false)), &|step| {
                if let Step::Downloading { total, .. } = step {
                    totals.lock().unwrap().push(total);
                }
            });
            assert!(
                totals.lock().unwrap().iter().all(|&t| t == sum),
                "{missing}"
            );
            let placed = (
                rig.target.join("Fake.clap").exists(),
                rig.data.join(PATCH).exists(),
            );
            let ok = missing.is_empty();
            assert_eq!(placed, (ok, ok), "{missing}");
            assert_eq!(result.is_ok_and(|r| r.content.is_some()), ok, "{missing}");
        });
    }
}

#[test]
#[cfg(target_os = "linux")]
fn a_content_folder_we_did_not_place_is_left_alone_and_not_downloaded() {
    for (there, downloads) in [
        (PATCH, false),
        ("Surge XT/notes.txt", false),
        ("surge-xt/patches_3rdparty/b.fxp", false),
        ("surge-xt/notes.txt", true),
        ("Surge XT/", true),
    ] {
        crate::settings::with_temp_config_home(|| {
            let rig = content_rig("");
            let path = rig.data.join(there);
            if there.ends_with('/') {
                std::fs::create_dir_all(&path).unwrap();
            } else {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, "mine").unwrap();
            }
            let catalog = content_catalog(&rig, "pack1");
            let plan = rig.plan(&catalog, &[]);
            assert_eq!(plan.content.is_some(), downloads, "{there}");
            let record = rig.run(&plan).unwrap();
            assert_eq!(record.content.is_some(), downloads, "{there}");
            if !there.ends_with('/') {
                assert_eq!(std::fs::read(&path).unwrap(), b"mine", "{there}");
            }
        });
    }
}

#[test]
#[cfg(target_os = "linux")]
fn an_update_and_an_uninstall_remove_the_content_folder_only_as_it_was_placed() {
    // The same folder again, or with a file of the user's added to it.
    for added in [false, true] {
        let rig = content_rig("");
        let first = content_catalog(&rig, "pack1");
        let record = rig.run(&rig.plan(&first, &[])).unwrap();
        if added {
            std::fs::write(rig.data.join("Surge XT/mine.txt"), "mine").unwrap();
        }
        let records = std::slice::from_ref(&record);
        assert!(rig.plan(&first, records).content.is_none());

        let second = content_catalog(&rig, "pack2");
        let plan = rig.plan(&second, records);
        assert_eq!(plan.content.is_none(), added);
        let updated = rig.run(&plan).unwrap();
        let patch = std::fs::read_to_string(rig.data.join(PATCH)).unwrap();
        assert_eq!(patch, if added { "pack1" } else { "pack2" });
        assert_eq!(updated.content == record.content, added);
        assert_eq!(names_in(&rig.data), ["Surge XT"]);

        let outcome = uninstall_uhe(&rig, &updated).unwrap();
        assert_eq!(rig.data.join("Surge XT").exists(), added);
        assert_eq!(outcome.kept.len(), usize::from(added));
    }
}

/// The new pack is brought beside the old one before that one is touched: a file added since
/// the plan, or a pack that cannot be brought, leaves the old one.
#[test]
#[cfg(target_os = "linux")]
fn an_update_that_cannot_finish_keeps_the_old_content() {
    let rig = content_rig("");
    let record = rig.run(&rig.plan(&content_catalog(&rig, "pack1"), &[]));
    let record = record.unwrap();
    let plan = rig.plan(&content_catalog(&rig, "pack2"), &[record]);
    let content = plan.content.unwrap();
    let staged = rig._tmp.path().join("staged");
    assert!(content.place(&staged).is_err(), "nothing to bring");
    std::fs::create_dir(&staged).unwrap();
    std::fs::write(rig.data.join("Surge XT/mine.txt"), "mine").unwrap();
    assert_eq!(content.place(&staged).unwrap(), None);
    assert_eq!(std::fs::read(rig.data.join(PATCH)).unwrap(), b"pack1");
    assert_eq!(names_in(&rig.data), ["Surge XT"]);
}

#[test]
fn a_failed_marker_write_leaves_no_temp_file() {
    let dir = TestDir::new("slim-tools");
    // A folder at the marker's name makes the final rename fail.
    std::fs::create_dir(dir.path().join(DATA_MARKER)).unwrap();
    let marker = DataMarker::Kept {
        catalog_id: "fake".into(),
        files_listed: true,
    };
    assert!(write_marker(dir.path(), &marker).is_err());
    assert_eq!(names_in(dir.path()), [DATA_MARKER]);
}
