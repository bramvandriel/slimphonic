//! Tests for `archive.rs`: the pure member filter on hand-written listings, the after-extraction
//! check on real directories, and `extract_members` against a fake `tar` that misbehaves.

use std::ffi::OsStr;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::archive::*;
use super::manifest::Archive;
use super::tools::{Member, MemberKind, Tool, ToolCtx};
use super::tools_tests::{zip_bytes, FakeTools};
use test_tmp::TestDir;

fn file(path: &str, size: u64) -> Member {
    Member {
        path: path.into(),
        size,
        kind: MemberKind::File,
    }
}

fn of_kind(path: &str, kind: MemberKind) -> Member {
    Member {
        path: path.into(),
        size: 0,
        kind,
    }
}

fn globs(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn wanted<'a>(plugins: &'a [String], companions: &'a [String]) -> Wanted<'a> {
    Wanted {
        plugins,
        companions,
        data: None,
        archive_size: 1000,
    }
}

#[test]
fn a_matching_regular_file_is_kept_and_other_members_are_not() {
    let members = [
        file("pre/Fake.clap", 100),
        file("pre/readme.txt", 10),
        file("other/Fake.clap", 100),
    ];
    let plugins = globs(&["pre/Fake.clap"]);
    let kept = safe_members(&members, &wanted(&plugins, &[])).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].path, "pre/Fake.clap");
    assert_eq!(kept[0].role, Role::Plugin);
}

#[test]
fn a_leading_dot_slash_in_the_listing_still_matches() {
    let members = [file("./pre/Fake.clap", 5)];
    let plugins = globs(&["pre/Fake.clap"]);
    let kept = safe_members(&members, &wanted(&plugins, &[])).unwrap();
    assert_eq!(kept[0].path, "./pre/Fake.clap");
}

#[test]
fn a_bundle_directory_brings_every_file_below_it() {
    let members = [
        of_kind("B.vst3", MemberKind::Dir),
        file("B.vst3/Contents/x86_64-linux/b.so", 50),
        file("B.vst3/Contents/Resources/img.png", 5),
        file("C.vst3/Contents/x86_64-linux/c.so", 50),
    ];
    let plugins = globs(&["B.vst3"]);
    let kept = safe_members(&members, &wanted(&plugins, &[])).unwrap();
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().all(|m| m.root == "B.vst3"));
    let found = hits(&kept);
    assert_eq!(
        found,
        [Hit {
            root: "B.vst3".into(),
            is_dir: true
        }]
    );
}

#[test]
fn a_single_file_hit_is_not_a_directory() {
    let members = [file("a/F.clap", 5)];
    let plugins = globs(&["a/F.clap"]);
    let kept = safe_members(&members, &wanted(&plugins, &[])).unwrap();
    assert!(!hits(&kept)[0].is_dir);
}

#[test]
fn a_glob_that_matches_nothing_is_an_error_naming_it() {
    let members = [file("pre/Fake.clap", 5)];
    let plugins = globs(&["pre/Missing.clap"]);
    let why = safe_members(&members, &wanted(&plugins, &[])).unwrap_err();
    assert!(why.contains("pre/Missing.clap"), "{why}");
    let plugins = globs(&["pre/Fake.clap"]);
    let companions = globs(&["pre/lib*.so"]);
    let why = safe_members(&members, &wanted(&plugins, &companions)).unwrap_err();
    assert!(why.contains("pre/lib*.so"), "{why}");
}

#[test]
fn companions_are_kept_with_their_own_role() {
    let members = [file("pre/Fake.clap", 5), file("pre/libx.so.1", 5)];
    let plugins = globs(&["pre/Fake.clap"]);
    let companions = globs(&["pre/libx.so.*"]);
    let kept = safe_members(&members, &wanted(&plugins, &companions)).unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[1].role, Role::Companion);
    assert_eq!(hits(&kept).len(), 1, "a companion is not a plugin hit");
}

/// A u-he tarball's shape: the library inside a data folder, an install script beside it.
fn uhe_listing() -> Vec<Member> {
    vec![
        of_kind("Z-1/", MemberKind::Dir),
        file("Z-1/install.sh", 10),
        of_kind("Z-1/Z/", MemberKind::Dir),
        file("Z-1/Z/Z.64.so", 100),
        file("Z-1/Z/Data/a [x].png", 10),
        file("Z-1/Z/Presets/Z/one.h2p", 10),
    ]
}

fn uhe_wanted(plugins: &[String]) -> Wanted<'_> {
    Wanted {
        plugins,
        companions: &[],
        data: Some("*/Z"),
        archive_size: 1000,
    }
}

#[test]
fn a_data_folder_brings_every_file_below_it_and_nothing_beside_it() {
    let plugins = globs(&["*/Z/Z.64.so"]);
    let kept = safe_members(&uhe_listing(), &uhe_wanted(&plugins)).unwrap();
    let mut paths: Vec<(&str, Role)> = kept.iter().map(|m| (m.path.as_str(), m.role)).collect();
    paths.sort_by_key(|p| p.0);
    assert_eq!(
        paths,
        [
            ("Z-1/Z/Data/a [x].png", Role::Data),
            ("Z-1/Z/Presets/Z/one.h2p", Role::Data),
            ("Z-1/Z/Z.64.so", Role::Plugin),
        ]
    );
    assert_eq!(data_root(&kept), Some("Z-1/Z"));
    // Only the folder reaches the tool's command line, never the odd inner names.
    let hits = hits(&kept);
    assert_eq!(hits.len(), 1);
    assert!(!hits[0].is_dir);
}

#[test]
fn a_data_folder_with_a_link_or_two_matches_or_none_is_refused() {
    let plugins = globs(&["*/Z/Z.64.so"]);
    let mut linked = uhe_listing();
    linked.push(of_kind("Z-1/Z/Presets/escape", MemberKind::Symlink));
    let why = safe_members(&linked, &uhe_wanted(&plugins)).unwrap_err();
    assert!(why.contains("link"), "{why}");

    let mut two = uhe_listing();
    two.push(file("Z-2/Z/other.txt", 1));
    let why = safe_members(&two, &uhe_wanted(&plugins)).unwrap_err();
    assert!(why.contains("two folders"), "{why}");

    let none = vec![file("Z-1/Q/Z.64.so", 1)];
    let plugins = globs(&["*/Q/Z.64.so"]);
    let why = safe_members(&none, &uhe_wanted(&plugins)).unwrap_err();
    assert!(why.contains("*/Z"), "{why}");

    let as_file = vec![file("Z-1/Z", 1), file("Z-1/Q/Z.64.so", 1)];
    let why = safe_members(&as_file, &uhe_wanted(&plugins)).unwrap_err();
    assert!(why.contains("not a folder"), "{why}");
}

#[test]
fn a_symlink_the_glob_reaches_is_refused() {
    for kind in [MemberKind::Symlink, MemberKind::Other] {
        let members = [of_kind("pre/Fake.clap", kind)];
        let plugins = globs(&["pre/Fake.clap"]);
        let why = safe_members(&members, &wanted(&plugins, &[])).unwrap_err();
        assert!(why.contains("link or device"), "{why}");
    }
}

#[test]
fn a_symlink_inside_a_matched_bundle_is_refused() {
    let members = [
        file("B.vst3/Contents/x86_64-linux/b.so", 5),
        of_kind("B.vst3/Contents/evil", MemberKind::Symlink),
    ];
    let plugins = globs(&["B.vst3"]);
    assert!(safe_members(&members, &wanted(&plugins, &[])).is_err());
}

#[test]
fn parent_directory_absolute_and_backslash_names_refuse_the_whole_archive() {
    let plugins = globs(&["pre/Fake.clap"]);
    // A backslash is a separator to `unzip` for a Windows-made zip.
    for bad in [
        "pre/../../evil.clap",
        "/etc/evil.clap",
        "../x",
        "pre\\..\\..\\evil.clap",
        "pre/odd\\name.clap",
    ] {
        let members = [file("pre/Fake.clap", 5), file(bad, 1)];
        let why = safe_members(&members, &wanted(&plugins, &[])).unwrap_err();
        assert!(why.contains("unsafe member name"), "{bad}: {why}");
    }
}

#[test]
fn a_member_named_like_a_tool_option_is_refused() {
    let members = [file("-evil/Fake.clap", 5)];
    let plugins = globs(&["*/Fake.clap"]);
    assert!(safe_members(&members, &wanted(&plugins, &[])).is_err());
}

#[test]
fn a_hit_not_named_like_a_plugin_is_refused() {
    let members = [file("pre/notes.txt", 5)];
    let plugins = globs(&["pre/notes.txt"]);
    assert!(safe_members(&members, &wanted(&plugins, &[])).is_err());
}

#[test]
fn the_declared_total_is_capped_at_sixty_four_times_the_archive() {
    assert_eq!(MAX_EXPANSION_RATIO, 64);
    let plugins = globs(&["F.clap"]);
    let ok = [file("F.clap", 2000), file("pad", 62_000)];
    safe_members(&ok, &wanted(&plugins, &[])).unwrap();
    let too_big = [file("F.clap", 2000), file("pad", 62_001)];
    let why = safe_members(&too_big, &wanted(&plugins, &[])).unwrap_err();
    assert!(why.contains("expand"), "{why}");
}

#[test]
fn the_absolute_total_cap_is_four_gib() {
    assert_eq!(MAX_TOTAL_BYTES, 4 * 1024 * 1024 * 1024);
    let plugins = globs(&["F.clap"]);
    let huge = [file("F.clap", MAX_TOTAL_BYTES + 1)];
    let want = Wanted {
        plugins: &plugins,
        companions: &[],
        data: None,
        archive_size: u64::MAX / 8,
    };
    assert!(safe_members(&huge, &want).is_err());
}

#[test]
fn a_hundred_thousand_members_are_too_many() {
    assert_eq!(MAX_MEMBERS, 100_000);
    let plugins = globs(&["F.clap"]);
    let mut members = vec![file("F.clap", 1)];
    members.extend((0..MAX_MEMBERS - 2).map(|i| file(&format!("f{i}"), 0)));
    assert_eq!(members.len(), MAX_MEMBERS - 1);
    safe_members(&members, &wanted(&plugins, &[])).unwrap();
    members.push(file("one-more", 0));
    let why = safe_members(&members, &wanted(&plugins, &[])).unwrap_err();
    assert!(why.contains("more than"), "{why}");
}

// ---- verify_extracted -----------------------------------------------------------------

fn safe(path: &str) -> SafeMember {
    SafeMember {
        path: path.into(),
        size: 1,
        root: path.into(),
        role: Role::Plugin,
    }
}

#[test]
fn a_clean_extraction_verifies() {
    let dir = TestDir::new("slim-tools");
    std::fs::create_dir_all(dir.path().join("pre")).unwrap();
    std::fs::write(dir.path().join("pre/F.clap"), b"x").unwrap();
    verify_extracted(dir.path(), &[safe("./pre/F.clap")]).unwrap();
}

#[test]
fn a_missing_file_fails_verification() {
    let dir = TestDir::new("slim-tools");
    let why = verify_extracted(dir.path(), &[safe("pre/F.clap")]).unwrap_err();
    assert!(why.contains("was not extracted"), "{why}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_symlink_in_place_of_a_file_fails_verification() {
    let dir = TestDir::new("slim-tools");
    std::fs::create_dir_all(dir.path().join("pre")).unwrap();
    std::os::unix::fs::symlink("/etc/hostname", dir.path().join("pre/F.clap")).unwrap();
    assert!(verify_extracted(dir.path(), &[safe("pre/F.clap")]).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn a_symlinked_directory_on_the_way_fails_verification() {
    let dir = TestDir::new("slim-tools");
    let outside = TestDir::new("slim-tools");
    std::fs::write(outside.path().join("F.clap"), b"x").unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("pre")).unwrap();
    assert!(verify_extracted(dir.path(), &[safe("pre/F.clap")]).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn an_unexpected_file_or_link_fails_verification() {
    let dir = TestDir::new("slim-tools");
    std::fs::write(dir.path().join("F.clap"), b"x").unwrap();
    std::fs::write(dir.path().join("stray"), b"x").unwrap();
    let why = verify_extracted(dir.path(), &[safe("F.clap")]).unwrap_err();
    assert!(why.contains("unexpected"), "{why}");
    std::fs::remove_file(dir.path().join("stray")).unwrap();
    std::os::unix::fs::symlink("F.clap", dir.path().join("alias")).unwrap();
    assert!(verify_extracted(dir.path(), &[safe("F.clap")]).is_err());
}

// ---- through the tools ----------------------------------------------------------------

#[cfg(target_os = "linux")]
#[test]
fn an_extraction_that_yields_a_symlink_is_rejected_afterwards() {
    // The listing says "regular file"; the extraction makes a symlink anyway.
    let fakes = FakeTools::new().script(
        Tool::Tar,
        r#"case "$1" in
  -tvf) echo "-rw-r--r-- u/g 5 2026-01-01 00:00 pre/Fake.clap";;
  -xf) mkdir -p "$4/pre"; ln -s /etc/hostname "$4/pre/Fake.clap";;
esac"#,
    );
    let ctx = ToolCtx {
        path: Some(fakes.path_env()),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let work = TestDir::new("slim-tools");
    let archive = ArchiveRef {
        path: Path::new("/nonexistent/a.tar.gz"),
        kind: Archive::TarGz,
        scratch: work.path(),
    };
    let members = list_members(&ctx, &archive).unwrap();
    let plugins = globs(&["pre/Fake.clap"]);
    let kept = safe_members(&members, &wanted(&plugins, &[])).unwrap();
    let dest = work.path().join("out");
    std::fs::create_dir_all(&dest).unwrap();
    let why = extract_members(&ctx, &archive, &kept, &dest).unwrap_err();
    assert!(why.contains("other than a plain file"), "{why}");
}

#[test]
fn a_none_archive_cannot_be_read() {
    let ctx = ToolCtx::new(Arc::new(AtomicBool::new(false)));
    let work = TestDir::new("slim-tools");
    let archive = ArchiveRef {
        path: Path::new("x"),
        kind: Archive::None,
        scratch: work.path(),
    };
    assert!(list_members(&ctx, &archive).is_err());
}

#[test]
fn tools_needed_per_archive_kind() {
    assert_eq!(tools_needed(Archive::TarXz), [Tool::Tar]);
    let zip = [Tool::Unzip, Tool::Tar][usize::from(cfg!(windows))];
    assert_eq!(tools_needed(Archive::Zip), [zip]);
    assert_eq!(tools_needed(Archive::SevenZ), [Tool::SevenZ]);
    assert_eq!(tools_needed(Archive::Deb), [Tool::Ar, Tool::Tar]);
    assert!(tools_needed(Archive::None).is_empty());
}

// ---- bundle directories are extracted by their directory name ---------------------------

const ODD_NAME: &str = "B.clap/res/a [b] ?.milk";

fn bundle_listing() -> Vec<Member> {
    vec![
        file("B.clap/B.clap", 4),
        file(ODD_NAME, 2),
        file("B.clap/res/plain.milk", 2),
    ]
}

#[test]
fn wildcard_names_inside_a_matched_bundle_are_not_refused() {
    let plugins = globs(&["B.clap"]);
    let kept = safe_members(&bundle_listing(), &wanted(&plugins, &[])).unwrap();
    assert_eq!(kept.len(), 3);
    assert_eq!(
        hits(&kept),
        [Hit {
            root: "B.clap".into(),
            is_dir: true
        }]
    );
}

#[test]
fn a_file_hit_with_a_wildcard_name_is_refused_naming_the_entry() {
    let plugins = globs(&["pre/*.clap"]);
    let members = [file("pre/Fa[ke.clap", 4)];
    let why = safe_members(&members, &wanted(&plugins, &[])).unwrap_err();
    assert!(
        why.contains("a file in the archive has a name this installer refuses")
            && why.contains("pre/Fa[ke.clap"),
        "{why}"
    );
    assert!(!why.contains("unsafe argument"), "{why}");
}

/// A fake `unzip` that logs its arguments and then runs the real one.
fn logging_unzip(log: &Path) -> FakeTools {
    FakeTools::new().script(
        Tool::Unzip,
        &format!(
            "echo \"$*\" >> '{}'\nexec /usr/bin/unzip \"$@\"",
            log.display()
        ),
    )
}

#[cfg(target_os = "linux")]
#[test]
fn a_zip_bundle_is_extracted_with_the_real_unzip_as_dir_slash_star() {
    let work = TestDir::new("slim-tools");
    let zip = work.path().join("a.zip");
    std::fs::write(
        &zip,
        zip_bytes(&[
            ("B.clap/B.clap", b"CLAP", 0o100755),
            (ODD_NAME, b"hi", 0o100644),
            ("other.txt", b"no", 0o100644),
        ]),
    )
    .unwrap();
    let log = work.path().join("log");
    let fakes = logging_unzip(&log);
    let ctx = ToolCtx {
        path: Some(fakes.path_env()),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let archive = ArchiveRef {
        path: &zip,
        kind: Archive::Zip,
        scratch: work.path(),
    };
    let members = list_members(&ctx, &archive).unwrap();
    let plugins = globs(&["B.clap"]);
    let kept = safe_members(&members, &wanted(&plugins, &[])).unwrap();
    let dest = work.path().join("out");
    std::fs::create_dir_all(&dest).unwrap();
    extract_members(&ctx, &archive, &kept, &dest).unwrap();
    assert_eq!(std::fs::read(dest.join(ODD_NAME)).unwrap(), b"hi");
    assert!(!dest.join("other.txt").exists());
    let logged = std::fs::read_to_string(&log).unwrap();
    let extraction = logged.lines().find(|l| l.starts_with("-o")).unwrap();
    assert!(extraction.contains(" B.clap/* "), "{extraction}");
    assert!(!extraction.contains("milk"), "{extraction}");
}

#[test]
fn a_zip_holding_a_link_or_a_name_outside_the_folder_is_refused() {
    let mut cases = vec![
        ("B.clap/res/evil", 0o120777, "link or device"),
        ("B.clap/../../evil.clap", 0o100644, "unsafe member name"),
    ];
    if cfg!(windows) {
        cases.push(("C:/evil.clap", 0o100644, "unsafe member name"));
        cases.push(("B.clap/B.clap:hidden", 0o100644, "unsafe member name"));
        // No regional code page holds an emoji.
        cases.push(("B.clap/🎹", 0o100644, "unpacker cannot read"));
    }
    for (name, mode, expected) in cases {
        let work = TestDir::new("slim-tools");
        let zip = work.path().join("a.zip");
        let bytes = zip_bytes(&[
            ("B.clap/B.clap", b"CLAP", 0o100755),
            (name, b"/etc/hostname", mode),
        ]);
        std::fs::write(&zip, bytes).unwrap();
        let ctx = ToolCtx::new(Arc::new(AtomicBool::new(false)));
        let archive = ArchiveRef {
            path: &zip,
            kind: Archive::Zip,
            scratch: work.path(),
        };
        let plugins = globs(&["B.clap"]);
        let why = list_members(&ctx, &archive)
            .and_then(|members| safe_members(&members, &wanted(&plugins, &[])))
            .unwrap_err();
        assert!(why.contains(expected), "{name}: {why}");
    }
}

// ---- non-ASCII member names, through the real tools ---------------------------------------

const ACCENTED: &str = "pkg/Café.clap";

/// Lists, filters, extracts and verifies `archive` with the real tools; the accented member
/// must land under its UTF-8 name.
fn assert_accented_member_installs(work: &TestDir, archive: &Path, kind: Archive) {
    let ctx = ToolCtx {
        path: None,
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let scratch = work.path().join("scratch");
    let archive = ArchiveRef {
        path: archive,
        kind,
        scratch: &scratch,
    };
    let members = list_members(&ctx, &archive).unwrap();
    let plugins = globs(&["pkg/*.clap"]);
    let kept = safe_members(&members, &wanted(&plugins, &[])).unwrap();
    let dest = work.path().join("out");
    std::fs::create_dir_all(&dest).unwrap();
    extract_members(&ctx, &archive, &kept, &dest).unwrap();
    assert_eq!(std::fs::read(dest.join(ACCENTED)).unwrap(), b"CLAP");
}

fn tar_with_accent() -> Vec<u8> {
    super::tools_tests::tar_bytes(&[(ACCENTED, b"CLAP")])
}

// A tarball does not say its names are UTF-8, so Windows' tar reads them in the code page.
#[cfg(target_os = "linux")]
#[test]
fn a_tarball_with_an_accented_member_lists_and_extracts() {
    if super::tools::which(Tool::Tar).is_none() {
        return;
    }
    let work = TestDir::new("slim-tools");
    let tar = work.path().join("a.tar");
    std::fs::write(&tar, tar_with_accent()).unwrap();
    assert_accented_member_installs(&work, &tar, Archive::TarGz);
}

#[test]
fn a_zip_with_an_accented_member_lists_and_extracts() {
    if super::tools::which(tools_needed(Archive::Zip)[0]).is_none() {
        return;
    }
    let work = TestDir::new("slim-tools");
    let zip = work.path().join("a.zip");
    std::fs::write(&zip, zip_bytes(&[(ACCENTED, b"CLAP", 0o100644)])).unwrap();
    assert_accented_member_installs(&work, &zip, Archive::Zip);
}

#[test]
fn a_deb_with_an_accented_member_lists_and_extracts() {
    if super::tools::which(Tool::Ar).is_none() || super::tools::which(Tool::Tar).is_none() {
        return;
    }
    let work = TestDir::new("slim-tools");
    let deb = work.path().join("a.deb");
    let data = tar_with_accent();
    let bytes = super::tools_tests::ar_bytes(&[("debian-binary", b"2.0\n"), ("data.tar", &data)]);
    std::fs::write(&deb, bytes).unwrap();
    assert_accented_member_installs(&work, &deb, Archive::Deb);
}

#[test]
fn a_seven_zip_with_an_accented_member_lists_and_extracts() {
    if super::tools::which(Tool::SevenZ).is_none() {
        return;
    }
    let work = TestDir::new("slim-tools");
    let src = work.path().join("src");
    std::fs::create_dir_all(src.join("pkg")).unwrap();
    std::fs::write(src.join(ACCENTED), b"CLAP").unwrap();
    let sevenz = work.path().join("a.7z");
    let mut make = super::tools::Invocation::new(
        Tool::SevenZ,
        [OsStr::new("a"), sevenz.as_os_str(), OsStr::new("pkg")],
    );
    make.cwd = Some(src);
    super::tools::run(make).unwrap();
    assert_accented_member_installs(&work, &sevenz, Archive::SevenZ);
}

#[test]
fn a_backslash_member_is_still_refused() {
    if super::tools::which(Tool::Tar).is_none() {
        return;
    }
    let work = TestDir::new("slim-tools");
    let tar = work.path().join("a.tar");
    std::fs::write(
        &tar,
        super::tools_tests::tar_bytes(&[("pkg\\..\\x.clap", b"X")]),
    )
    .unwrap();
    let ctx = ToolCtx {
        path: None,
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let archive = ArchiveRef {
        path: &tar,
        kind: Archive::TarGz,
        scratch: work.path(),
    };
    let members = list_members(&ctx, &archive).unwrap();
    let plugins = globs(&["pkg/*.clap"]);
    let why = safe_members(&members, &wanted(&plugins, &[])).unwrap_err();
    assert!(why.contains("unsafe member name"), "{why}");
}

#[test]
fn a_listing_with_octal_escapes_says_to_install_a_utf8_locale() {
    let plugins = globs(&["pkg/*.clap"]);
    let members = [file("pkg/Caf\\303\\251.clap", 4)];
    let why = safe_members(&members, &wanted(&plugins, &[])).unwrap_err();
    assert!(why.contains("UTF-8 locale"), "{why}");
}
