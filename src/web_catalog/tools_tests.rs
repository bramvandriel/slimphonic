//! Tests for `tools.rs`: argv of every builder, the validation and exit-code rules, the
//! parsers on real captured listings, `run()` against fake tools (shell scripts on a private
//! `PATH`, so no real tool is touched), and the real `tar`, `ar` and `unzip` on archives the
//! tests write byte by byte. Only the `7z` test needs a tool CI's image does not have.

#[cfg(target_os = "linux")]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use super::tools::*;
use crate::platform::os::Os;

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

/// A private scratch directory, removed on drop.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new() -> Self {
        let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("slim-tools-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A directory of executable shell scripts named like the real tools. `run()` is pointed at it
/// through `Invocation::with_path`, so the real tools are never reached.
pub(crate) struct FakeTools {
    dir: TempDir,
}

impl FakeTools {
    pub(crate) fn new() -> Self {
        FakeTools {
            dir: TempDir::new(),
        }
    }

    pub(crate) fn script(self, tool: Tool, body: &str) -> Self {
        let path = self.dir.path().join(tool.program());
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        #[cfg(target_os = "linux")]
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        self
    }

    /// `inv` with the fake directory in front of the real `PATH` (the scripts still need
    /// `sleep`, `env` and friends); a fake always shadows the real tool of its name.
    fn inv(&self, inv: Invocation) -> Invocation {
        let mut dirs = vec![self.dir.path().to_path_buf()];
        dirs.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        inv.with_path(std::env::join_paths(dirs).unwrap())
    }

    /// A `$PATH` with the fakes in front of the real one.
    pub(crate) fn path_env(&self) -> std::ffi::OsString {
        let mut dirs = vec![self.dir.path().to_path_buf()];
        dirs.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        std::env::join_paths(dirs).unwrap()
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
}

fn argv(inv: &Invocation) -> Vec<&str> {
    inv.args.iter().map(|a| a.to_str().unwrap()).collect()
}

fn members(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

// ---- builders -------------------------------------------------------------------------

#[test]
fn curl_download_argv_is_exact() {
    let dest = Path::new("/tmp/x/a.tar.gz");
    let req = CurlDownload {
        url: "https://github.com/a/b.tgz",
        dest,
        max_bytes: 123,
        resume: false,
    };
    let inv = curl_download(&req).unwrap();
    let ua = format!("Slimphonic/{}", env!("CARGO_PKG_VERSION"));
    assert_eq!(
        argv(&inv),
        [
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "5",
            "--tlsv1.2",
            "--retry",
            "2",
            "--connect-timeout",
            "15",
            "--speed-limit",
            "1024",
            "--speed-time",
            "60",
            "--max-filesize",
            "123",
            "-A",
            ua.as_str(),
            "-w",
            "%{http_code} %{url_effective}",
            "-o",
            "/tmp/x/a.tar.gz",
            "https://github.com/a/b.tgz",
        ]
    );
    assert!(
        !argv(&inv).contains(&"--max-time"),
        "a slow link must not be cut off"
    );
    assert_eq!(inv.tool, Tool::Curl);
}

#[test]
fn curl_resume_adds_continue_flag_and_refuses_non_https() {
    let dest = Path::new("/tmp/a");
    let req = CurlDownload {
        url: "https://h/x",
        dest,
        max_bytes: 1,
        resume: true,
    };
    let args = curl_download(&req).unwrap().argv();
    let at = args.iter().position(|a| a == "-C").unwrap();
    assert_eq!(args[at + 1], "-");
    for url in [
        "http://h/x",
        "ftp://h/x",
        "-o/etc/passwd",
        "https://h/a b",
        "https://h/\n",
    ] {
        let req = CurlDownload {
            url,
            dest,
            max_bytes: 1,
            resume: false,
        };
        assert!(
            matches!(curl_download(&req), Err(ToolError::BadArgument(_))),
            "{url}"
        );
    }
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn archive_builders_argv_is_exact() {
    let a = Path::new("/p/a.tar.xz");
    let d = Path::new("/out");
    let m = members(&["x/y.clap", "x/z.so"]);
    assert_eq!(argv(&tar_list(a)), ["-tvf", "/p/a.tar.xz"]);
    assert_eq!(
        argv(&tar_extract(a, &m, &[], d).unwrap()),
        [
            "-xf",
            "/p/a.tar.xz",
            "-C",
            "/out",
            "--no-same-owner",
            "--no-same-permissions",
            "--",
            "x/y.clap",
            "x/z.so"
        ]
    );
    let z = Path::new("/p/a.zip");
    assert_eq!(argv(&unzip_list(z)), ["-Z", "/p/a.zip"]);
    assert_eq!(
        argv(&unzip_extract(z, &m, &[], d).unwrap()),
        ["-o", "-qq", "/p/a.zip", "x/y.clap", "x/z.so", "-d", "/out"]
    );
    let deb = Path::new("/p/a.deb");
    assert_eq!(argv(&ar_list(deb)), ["t", "/p/a.deb"]);
    let x = ar_extract(deb, "data.tar.xz", d).unwrap();
    assert_eq!(argv(&x), ["x", "/p/a.deb", "data.tar.xz"]);
    assert_eq!(x.cwd.as_deref(), Some(d));
    let s = Path::new("/p/a.7z");
    assert_eq!(argv(&sevenz_list(s)), ["l", "-slt", "/p/a.7z"]);
    assert_eq!(
        argv(&sevenz_extract(s, &m, &[], d).unwrap()),
        ["x", "-y", "-o/out", "/p/a.7z", "x/y.clap", "x/z.so"]
    );
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn a_relative_archive_path_cannot_read_as_an_option() {
    let inv = tar_list(Path::new("-evil.tar"));
    assert_eq!(argv(&inv), ["-tvf", "./-evil.tar"]);
}

#[test]
fn member_names_are_validated_by_every_extract_builder() {
    let ok = [
        "a.clap",
        "dir/Some Plugin.clap",
        "a/b/c.so",
        "x..y/z",
        "ü/é.so",
    ];
    for name in ok {
        assert!(check_member_name(name).is_ok(), "{name}");
    }
    let bad = [
        "",
        "/etc/passwd",
        "../x",
        "a/../b",
        "a/..",
        "-rf",
        "-",
        "@list",
        "a\\b",
        "a\nb",
        "a\0b",
        "a\u{7f}",
        "*.clap",
        "a?b",
        "a[1]",
    ];
    for name in bad {
        assert!(check_member_name(name).is_err(), "{name:?}");
        let m = members(&[name]);
        let (a, d) = (Path::new("a"), Path::new("d"));
        assert!(tar_extract(a, &m, &[], d).is_err());
        assert!(unzip_extract(a, &m, &[], d).is_err());
        assert!(sevenz_extract(a, &m, &[], d).is_err());
        assert!(ar_extract(a, name, d).is_err());
    }
    assert!(check_member_name(&"a".repeat(5000)).is_err());
    assert!(
        tar_extract(Path::new("a"), &[], &[], Path::new("d")).is_err(),
        "no members"
    );
}

// ---- exit codes and messages ----------------------------------------------------------

#[test]
fn exit_code_matrix() {
    for tool in Tool::ALL {
        assert!(accepts(tool, Some(0), ""), "{tool} 0");
        assert!(!accepts(tool, None, ""), "{tool} signal");
        assert!(!accepts(tool, Some(2), ""), "{tool} 2");
    }
    for tool in [Tool::Tar, Tool::Ar, Tool::SevenZ, Tool::Curl] {
        assert!(!accepts(tool, Some(1), "warning: stripped"), "{tool} 1");
    }
    assert!(accepts(
        Tool::Unzip,
        Some(1),
        "warning:  stripped absolute path spec from /x\n"
    ));
    assert!(accepts(Tool::Unzip, Some(1), ""));
    assert!(!accepts(
        Tool::Unzip,
        Some(1),
        "warning: skipping something\n"
    ));
    assert!(!accepts(
        Tool::Unzip,
        Some(1),
        "warning: stripped x\nerror: boom\n"
    ));
    assert!(!accepts(Tool::Unzip, Some(2), "warning: stripped x"));
}

#[test]
fn failure_messages_are_readable() {
    let curl = |code| ToolError::Failed {
        tool: Tool::Curl,
        code: Some(code),
        stderr_tail: "x".into(),
    };
    assert!(curl(22).to_string().contains("refused"));
    assert!(curl(18).to_string().contains("ended early"));
    assert!(curl(28).to_string().contains("stalled"));
    assert!(curl(63).to_string().contains("larger than expected"));
    assert!(curl(99).to_string().contains("curl exit 99"));
    let tar = ToolError::Failed {
        tool: Tool::Tar,
        code: None,
        stderr_tail: String::new(),
    };
    assert_eq!(tar.to_string(), "tar was killed by a signal");
    assert!(ToolError::NotFound(Tool::SevenZ).to_string().contains("7z"));
}

// ---- parsers --------------------------------------------------------------------------

const TAR_GNU: &str = "\
drwxrwxr-x bram/bram 0 2026-10-09 15:51 d/
-rw-rw-r-- bram/bram 3 2026-10-09 15:51 d/sub/b c.clap
lrwxrwxrwx bram/bram 0 2026-10-09 15:51 d/lnk -> a.txt
hrw-r--r-- bram/bram 0 2026-10-09 15:51 d/hard link to d/a.txt
-rw-rw-r-- bram/bram 1234567890123 2026-10-09 15:51 d/big
this line is garbage
-rw-rw-r-- bram/bram notasize 2026-10-09 15:51 d/bad
";

#[test]
fn parse_tar_list_gnu() {
    let got = parse_tar_list(TAR_GNU);
    let kinds: Vec<_> = got
        .iter()
        .map(|m| (m.path.as_str(), m.size, m.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("d", 0, MemberKind::Dir),
            ("d/sub/b c.clap", 3, MemberKind::File),
            ("d/lnk", 0, MemberKind::Symlink),
            ("d/hard", 0, MemberKind::Other),
            ("d/big", 1_234_567_890_123, MemberKind::File),
        ]
    );
}

#[test]
fn parse_tar_list_bsdtar() {
    let text = "-rw-r--r--  0 bram   staff    4096 Oct  9 15:51 some dir/x.clap\n\
                lrwxr-xr-x  0 bram   staff       0 Oct  9 15:51 l -> t\n";
    let got = parse_tar_list(text);
    assert_eq!(got[0].path, "some dir/x.clap");
    assert_eq!(got[0].size, 4096);
    assert_eq!(
        (got[1].path.as_str(), got[1].kind),
        ("l", MemberKind::Symlink)
    );
}

#[test]
fn parse_unzip_list_reads_zipinfo() {
    let text = "\
Archive:  t.zip
Zip file size: 741 bytes, number of entries: 5
drwxrwxr-x  3.0 unx        0 bx stor 26-Oct-09 15:51 d/
-rw-rw-r--  3.0 unx        3 tx stor 26-Oct-09 15:51 d/sub/b c.clap
lrwxrwxrwx  3.0 unx        5 bx stor 26-Oct-09 15:51 d/lnk
5 files, 11 bytes uncompressed, 11 bytes compressed:  0.0%
";
    let got = parse_unzip_list(text);
    let kinds: Vec<_> = got
        .iter()
        .map(|m| (m.path.as_str(), m.size, m.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("d", 0, MemberKind::Dir),
            ("d/sub/b c.clap", 3, MemberKind::File),
            ("d/lnk", 5, MemberKind::Symlink),
        ]
    );
}

/// A zip made on Windows (MT Power DrumKit 2's): DOS attributes and the host `fat`. Without the
/// host a seven-letter token is not taken for a mode.
#[test]
fn parse_unzip_list_reads_dos_attribute_entries() {
    let text = "\
Archive:  m.zip
Zip file size: 63865691 bytes, number of entries: 4
-rw----     3.1 fat     1033 bx defN 25-Dec-10 05:07 INSTALL on Arch.txt
drwx---     3.1 fat        0 bx stor 26-Jul-23 11:40 MT-PowerDrumKit.vst3/
-rw----     3.1 fat    18340 bx defN 26-Jul-23 11:40 MT-PowerDrumKit.vst3/Contents/a b.png
-rw----     3.1 unx       10 bx defN 26-Jul-23 11:40 not-dos.txt
4 files, 19373 bytes uncompressed, 1 bytes compressed:  0.0%
";
    let got: Vec<_> = parse_unzip_list(text)
        .iter()
        .map(|m| (m.path.clone(), m.size, m.kind))
        .collect();
    assert_eq!(
        got,
        [
            ("INSTALL on Arch.txt".to_string(), 1033, MemberKind::File),
            ("MT-PowerDrumKit.vst3".to_string(), 0, MemberKind::Dir),
            (
                "MT-PowerDrumKit.vst3/Contents/a b.png".to_string(),
                18340,
                MemberKind::File
            ),
        ]
    );
}

/// An archiver that stores no Unix file type (Wolf Shaper's release zip): zipinfo shows `?`;
/// a name ending in `/` is a directory, anything else a plain file.
#[test]
fn parse_unzip_list_reads_entries_without_a_file_type() {
    let text = "\
Archive:  w.zip
Zip file size: 5089663 bytes, number of entries: 3
?rwxr-xr-x  2.0 unx        0 b- stor 23-May-14 16:36 wolf-shaper.vst3/
?rw-r--r--  2.0 unx  1844328 bl defN 23-May-14 16:36 wolf-shaper.clap
?rw-r--r--  2.0 unx  1889352 bl defN 23-May-14 16:36 wolf-shaper.vst3/Contents/x86_64-linux/wolf-shaper.so
3 files, 3733680 bytes uncompressed, 1 bytes compressed:  0.0%
";
    let got: Vec<_> = parse_unzip_list(text)
        .iter()
        .map(|m| (m.path.clone(), m.size, m.kind))
        .collect();
    assert_eq!(
        got,
        [
            ("wolf-shaper.vst3".to_string(), 0, MemberKind::Dir),
            ("wolf-shaper.clap".to_string(), 1844328, MemberKind::File),
            (
                "wolf-shaper.vst3/Contents/x86_64-linux/wolf-shaper.so".to_string(),
                1889352,
                MemberKind::File
            ),
        ]
    );
}

#[test]
fn parse_ar_list_is_one_name_per_line() {
    let got = parse_ar_list("debian-binary\r\ncontrol.tar.xz\n\ndata.tar.xz\n");
    let names: Vec<_> = got.iter().map(|m| m.path.as_str()).collect();
    assert_eq!(names, ["debian-binary", "control.tar.xz", "data.tar.xz"]);
}

const SEVENZ: &str = "\
7-Zip 23.01 (x64)

Listing archive: t.7z

--
Path = t.7z
Type = 7z
Size = 99999

----------
Path = d
Size = 0
Attributes = D drwxrwxr-x

Path = d/a b.txt
Size = 3
Attributes = A -rw-rw-r--

Path = d/lnk
Size = 5
Attributes = A lrwxrwxrwx

Path = win
Size = 7
Attributes = D
Folder = +

Path = nobreak
Size = 1
Path = last
Size = 2
";

#[test]
fn parse_sevenz_list_reads_slt_blocks() {
    let got = parse_sevenz_list(SEVENZ);
    let kinds: Vec<_> = got
        .iter()
        .map(|m| (m.path.as_str(), m.size, m.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("d", 0, MemberKind::Dir),
            ("d/a b.txt", 3, MemberKind::File),
            ("d/lnk", 5, MemberKind::Symlink),
            ("win", 7, MemberKind::Dir),
            ("nobreak", 1, MemberKind::File),
            ("last", 2, MemberKind::File),
        ],
        "the archive's own Path above the separator is not a member"
    );
}

#[test]
fn parsers_stop_at_the_entry_cap() {
    let over = MAX_LIST_ENTRIES + 50;
    let tar = "-rw-r--r-- u/g 1 2026-01-01 00:00 f\n".repeat(over);
    assert_eq!(parse_tar_list(&tar).len(), MAX_LIST_ENTRIES);
    let zip = "-rw-r--r--  3.0 unx 1 tx stor 26-Jan-01 00:00 f\n".repeat(over);
    assert_eq!(parse_unzip_list(&zip).len(), MAX_LIST_ENTRIES);
    assert_eq!(parse_ar_list(&"f\n".repeat(over)).len(), MAX_LIST_ENTRIES);
    let sz = format!("----------\n{}", "Path = f\nSize = 1\n\n".repeat(over));
    assert_eq!(parse_sevenz_list(&sz).len(), MAX_LIST_ENTRIES);
}

#[test]
fn parsers_survive_garbage() {
    let junk = "\u{0}\u{1}\u{ff}\n\n   \n-\n----------\nPath =\n= =\nd\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\n";
    assert!(parse_tar_list(junk).is_empty());
    assert!(parse_unzip_list(junk).is_empty());
    let _ = parse_ar_list(junk);
    let _ = parse_sevenz_list(junk);
    assert!(parse_tar_list("").is_empty() && parse_sevenz_list("").is_empty());
}

// ---- run() against fake tools ---------------------------------------------------------

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn success_returns_stdout_and_stderr() {
    let fake = FakeTools::new().script(Tool::Tar, "echo listing; echo note >&2; exit 0");
    let out = run(fake.inv(tar_list(Path::new("a.tar")))).unwrap();
    assert_eq!(out.stdout, "listing\n");
    assert_eq!(out.stderr, "note\n");
    assert!(!out.stdout_truncated);
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn failure_carries_code_and_stderr_tail() {
    let fake = FakeTools::new().script(Tool::Ar, "echo 'ar: broken archive' >&2; exit 3");
    let err = run(fake.inv(ar_list(Path::new("a.deb")))).unwrap_err();
    match &err {
        ToolError::Failed {
            tool,
            code,
            stderr_tail,
        } => {
            assert_eq!((*tool, *code), (Tool::Ar, Some(3)));
            assert_eq!(stderr_tail, "ar: broken archive");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(err.to_string(), "ar failed (exit 3): ar: broken archive");
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn unzip_warning_exit_is_tolerated_only_for_the_stripped_path_warning() {
    let fake = FakeTools::new().script(
        Tool::Unzip,
        "echo 'warning:  stripped absolute path spec from /x' >&2; exit 1",
    );
    let inv = unzip_extract(Path::new("a.zip"), &members(&["x"]), &[], Path::new("d")).unwrap();
    assert!(run(fake.inv(inv)).is_ok());
    let fake = FakeTools::new().script(Tool::Unzip, "echo 'error: oops' >&2; exit 1");
    let inv = unzip_extract(Path::new("a.zip"), &members(&["x"]), &[], Path::new("d")).unwrap();
    assert!(matches!(
        run(fake.inv(inv)),
        Err(ToolError::Failed { code: Some(1), .. })
    ));
}

#[test]
fn a_missing_tool_is_not_found() {
    let fake = FakeTools::new();
    // The fake directory alone, so a real 7z cannot answer.
    let err = run(sevenz_list(Path::new("a.7z")).with_path(fake.file(""))).unwrap_err();
    assert!(matches!(err, ToolError::NotFound(Tool::SevenZ)));
}

/// True once `pid` is gone from `/proc`: a zombie would still be listed.
fn gone(pid: &str) -> bool {
    !Path::new("/proc").join(pid.trim()).exists()
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn a_timeout_kills_and_reaps_the_child() {
    let fake = FakeTools::new().script(
        Tool::Tar,
        "echo $$ > \"$(dirname \"$0\")/pid\"; exec sleep 30",
    );
    let started = Instant::now();
    let inv = fake
        .inv(tar_list(Path::new("a.tar")))
        .with_timeout(Duration::from_millis(300));
    assert!(matches!(run(inv), Err(ToolError::Timeout(Tool::Tar))));
    assert!(started.elapsed() < Duration::from_secs(10));
    let pid = std::fs::read_to_string(fake.file("pid")).unwrap();
    assert!(gone(&pid), "child {pid} left behind");
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn a_cancel_kills_and_reaps_the_child() {
    let fake = FakeTools::new().script(
        Tool::Curl,
        "echo $$ > \"$(dirname \"$0\")/pid\"; exec sleep 30",
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let setter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        flag.store(true, Ordering::Relaxed);
    });
    let req = CurlDownload {
        url: "https://h/x",
        dest: Path::new("o"),
        max_bytes: 1,
        resume: false,
    };
    let inv = fake.inv(curl_download(&req).unwrap()).with_cancel(cancel);
    let started = Instant::now();
    assert!(matches!(run(inv), Err(ToolError::Cancelled)));
    assert!(started.elapsed() < Duration::from_secs(10));
    setter.join().unwrap();
    let pid = std::fs::read_to_string(fake.file("pid")).unwrap();
    assert!(gone(&pid), "child {pid} left behind");
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn a_flood_of_output_is_capped_to_its_tail() {
    let fake = FakeTools::new().script(
        Tool::Tar,
        "i=0; while [ $i -lt 2000 ]; do echo \"line $i xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"; i=$((i+1)); done; \
         echo END; echo END >&2",
    );
    let mut inv = fake.inv(Invocation::new(Tool::Tar, ["x"]));
    inv.stdout_cap = 1000;
    let out = run(inv).unwrap();
    assert!(out.stdout.len() <= 1000);
    assert!(out.stdout.ends_with("END\n"), "the tail is kept");
    assert!(out.stdout_truncated);
    assert_eq!(out.stderr, "END\n");
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn the_child_gets_a_clean_environment_and_no_stdin() {
    let fake = FakeTools::new().script(
        Tool::Tar,
        "env | cut -d= -f1 | sort; echo ---; echo \"$LC_ALL\"; echo ---; cat | wc -c",
    );
    let out = run(fake.inv(Invocation::new(Tool::Tar, ["x"]))).unwrap();
    let (names, rest) = out.stdout.split_once("---\n").unwrap();
    let allowed = [
        "PATH",
        "HOME",
        "LC_ALL",
        "LANG",
        "PWD",
        "SHLVL",
        "_",
        "OLDPWD",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "CURL_CA_BUNDLE",
    ];
    for name in names.lines() {
        assert!(allowed.contains(&name), "leaked {name}");
    }
    assert!(names.lines().any(|n| n == "PATH"));
    assert_eq!(rest, "C.UTF-8\n---\n0\n", "LC_ALL=C.UTF-8 and stdin at EOF");
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn cwd_is_honoured() {
    let fake = FakeTools::new().script(Tool::Ar, "pwd");
    let work = TempDir::new();
    let mut inv = fake.inv(Invocation::new(Tool::Ar, ["x"]));
    inv.cwd = Some(work.path().to_path_buf());
    let out = run(inv).unwrap();
    let want = std::fs::canonicalize(work.path()).unwrap();
    assert_eq!(Path::new(out.stdout.trim()), want);
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn a_fake_listing_round_trips_through_its_parser() {
    let fake = FakeTools::new().script(
        Tool::Tar,
        "echo '-rw-r--r-- u/g 12 2026-01-01 00:00 pkg/x.clap'",
    );
    let out = run(fake.inv(tar_list(Path::new("a.tar")))).unwrap();
    let got = parse_tar_list(&out.stdout);
    assert_eq!(
        got,
        [Member {
            path: "pkg/x.clap".into(),
            size: 12,
            kind: MemberKind::File
        }]
    );
}

#[test]
fn which_ignores_relative_and_non_executable_entries() {
    let fake = FakeTools::new().script(Tool::Tar, "exit 0");
    let plain = fake.file("unzip");
    std::fs::write(&plain, "x").unwrap();
    let dir = fake.file("");
    // Reach `which_in` through `run`: a non-executable `unzip` is "not found".
    let inv = Invocation::new(Tool::Unzip, ["-h"]).with_path(dir);
    assert!(matches!(run(inv), Err(ToolError::NotFound(Tool::Unzip))));
}

#[test]
fn available_and_missing_agree() {
    let set = available();
    for tool in Tool::ALL {
        assert_eq!(set.has(tool), which(tool).is_some());
    }
    assert_eq!(
        set.missing().len(),
        Tool::ALL.iter().filter(|t| !set.has(**t)).count()
    );
}

// ---- real tools, on archives written here byte by byte --------------------------------

fn octal(field: &mut [u8], value: u64) {
    let text = format!("{:0width$o}\0", value, width = field.len() - 1);
    field.copy_from_slice(text.as_bytes());
}

/// A ustar archive of (name, content) files, one directory entry first.
pub(crate) fn tar_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let header = |name: &str, size: usize, kind: u8| {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        octal(&mut h[100..108], if kind == b'5' { 0o755 } else { 0o644 });
        octal(&mut h[108..116], 0);
        octal(&mut h[116..124], 0);
        octal(&mut h[124..136], size as u64);
        octal(&mut h[136..148], 0);
        h[148..156].fill(b' ');
        h[156] = kind;
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        let sum: u32 = h.iter().map(|b| *b as u32).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        h
    };
    let mut out = header("pkg/", 0, b'5').to_vec();
    for (name, data) in files {
        out.extend_from_slice(&header(name, data.len(), b'0'));
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

#[test]
fn real_tar_lists_and_extracts_only_the_named_member() {
    let work = TempDir::new();
    let archive = work.path().join("a.tar");
    std::fs::write(
        &archive,
        tar_bytes(&[("pkg/x.clap", b"CLAP"), ("pkg/other.txt", b"no")]),
    )
    .unwrap();
    let listing = run(tar_list(&archive)).unwrap();
    let got = parse_tar_list(&listing.stdout);
    let names: Vec<_> = got
        .iter()
        .map(|m| (m.path.as_str(), m.size, m.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("pkg", 0, MemberKind::Dir),
            ("pkg/x.clap", 4, MemberKind::File),
            ("pkg/other.txt", 2, MemberKind::File)
        ]
    );
    let dest = work.path().join("out");
    std::fs::create_dir(&dest).unwrap();
    run(tar_extract(&archive, &members(&["pkg/x.clap"]), &[], &dest).unwrap()).unwrap();
    assert_eq!(std::fs::read(dest.join("pkg/x.clap")).unwrap(), b"CLAP");
    assert!(!dest.join("pkg/other.txt").exists());
}

#[test]
fn real_tar_failure_is_reported() {
    let work = TempDir::new();
    let archive = work.path().join("bad.tar");
    std::fs::write(&archive, vec![7u8; 2048]).unwrap();
    assert!(matches!(
        run(tar_list(&archive)),
        Err(ToolError::Failed {
            tool: Tool::Tar,
            ..
        })
    ));
}

/// An `ar` archive (what a .deb is) of (name, content) members.
pub(crate) fn ar_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = b"!<arch>\n".to_vec();
    for (name, data) in files {
        let header = format!(
            "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            format!("{name}/"),
            0,
            0,
            0,
            100644,
            data.len()
        );
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    out
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn real_ar_lists_and_extracts_one_member() {
    let work = TempDir::new();
    let deb = work.path().join("a.deb");
    std::fs::write(
        &deb,
        ar_bytes(&[("debian-binary", b"2.0\n"), ("data.tar.xz", b"DATA")]),
    )
    .unwrap();
    let names: Vec<_> = parse_ar_list(&run(ar_list(&deb)).unwrap().stdout)
        .into_iter()
        .map(|m| m.path)
        .collect();
    assert_eq!(names, ["debian-binary", "data.tar.xz"]);
    let dest = work.path().join("out");
    std::fs::create_dir(&dest).unwrap();
    run(ar_extract(&deb, "data.tar.xz", &dest).unwrap()).unwrap();
    assert_eq!(std::fs::read(dest.join("data.tar.xz")).unwrap(), b"DATA");
    assert!(!dest.join("debian-binary").exists());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A zip of stored (name, content, unix mode) entries.
pub(crate) fn zip_bytes(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data, mode) in files {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let mut local = Vec::new();
        // General-purpose bit 11 marks the name as UTF-8, as every modern zip writer does.
        let flags = if name.is_ascii() { 0u8 } else { 8 };
        local.extend_from_slice(&[0x50, 0x4b, 3, 4, 10, 0, 0, flags, 0, 0, 0, 0, 0x21, 0]);
        for v in [crc, data.len() as u32, data.len() as u32] {
            local.extend_from_slice(&v.to_le_bytes());
        }
        local.extend_from_slice(&(name.len() as u16).to_le_bytes());
        local.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&local);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        central.extend_from_slice(&[
            0x50, 0x4b, 1, 2, 0x1e, 3, 10, 0, 0, flags, 0, 0, 0, 0, 0x21, 0,
        ]);
        for v in [crc, data.len() as u32, data.len() as u32] {
            central.extend_from_slice(&v.to_le_bytes());
        }
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0; 8]);
        central.extend_from_slice(&(mode << 16).to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let start = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&[0x50, 0x4b, 5, 6, 0, 0, 0, 0]);
    let n = files.len() as u16;
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

#[test]
// Linux only: the fakes are shell scripts and the real tools are the Linux ones (the catalogue is Linux only, docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn real_unzip_lists_and_extracts_only_the_named_member() {
    let work = TempDir::new();
    let archive = work.path().join("a.zip");
    let zip = zip_bytes(&[
        ("pkg/x.clap", b"CLAP", 0o100755),
        ("pkg/link", b"x.clap", 0o120777),
        ("pkg/o.txt", b"no", 0o100644),
    ]);
    std::fs::write(&archive, zip).unwrap();
    let got = parse_unzip_list(&run(unzip_list(&archive)).unwrap().stdout);
    let seen: Vec<_> = got
        .iter()
        .map(|m| (m.path.as_str(), m.size, m.kind))
        .collect();
    assert_eq!(
        seen,
        [
            ("pkg/x.clap", 4, MemberKind::File),
            ("pkg/link", 6, MemberKind::Symlink),
            ("pkg/o.txt", 2, MemberKind::File)
        ]
    );
    let dest = work.path().join("out");
    std::fs::create_dir(&dest).unwrap();
    run(unzip_extract(&archive, &members(&["pkg/x.clap"]), &[], &dest).unwrap()).unwrap();
    assert_eq!(std::fs::read(dest.join("pkg/x.clap")).unwrap(), b"CLAP");
    assert!(!dest.join("pkg/o.txt").exists());
}

/// `7z a -mx0 -mhc=off s/a.txt` (contents "hi\n"); 7z has no tiny hand-writable format.
const SEVENZ_ARCHIVE: &str = "377abcaf271c00049946c0fc03000000000000004a000000000000009b4be9d368690a0104060001090300070b01000101000c0300080a017a7a6fed0000050111110073002f0061002e00740078007400000019020000140a0100a420bcacf557dd01150601002080b4810000";

/// Needs the `7z` tool, which CI's ubuntu image does not have: run it with `--ignored`.
#[test]
#[ignore = "needs the 7z tool"]
fn real_sevenz_lists_and_extracts() {
    let work = TempDir::new();
    let archive = work.path().join("a.7z");
    let bytes: Vec<u8> = (0..SEVENZ_ARCHIVE.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&SEVENZ_ARCHIVE[i..i + 2], 16).unwrap())
        .collect();
    std::fs::write(&archive, bytes).unwrap();
    let got = parse_sevenz_list(&run(sevenz_list(&archive)).unwrap().stdout);
    assert_eq!(got.len(), 1);
    assert_eq!(
        (got[0].path.as_str(), got[0].size, got[0].kind),
        ("s/a.txt", 3, MemberKind::File)
    );
    let dest = work.path().join("out");
    std::fs::create_dir(&dest).unwrap();
    run(sevenz_extract(&archive, &members(&["s/a.txt"]), &[], &dest).unwrap()).unwrap();
    assert_eq!(std::fs::read(dest.join("s/a.txt")).unwrap(), b"hi\n");
}

// ---- the one-spawner rule -------------------------------------------------------------

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Only `web_catalog/tools.rs` may spawn a program, so every external byte and wait is bounded
/// in one place.
#[test]
fn only_tools_rs_spawns_processes() {
    // Built in pieces so this file does not contain the literal itself.
    let needle = format!("{}::{}", "Command", "new");
    // Exempt: a test that launches `xclock` as a stand-in X client for the live GUI-docking
    // check; it is #[ignore]d, never ships, and has nothing to do with downloads. And the
    // plugin output test, which reruns this test binary as a child (the redirect takes fd 1).
    let exempt = [
        "web_catalog/tools.rs",
        "ui/native_gui_live_tests.rs",
        "app_log/tests.rs",
        // A `sleep` child that must still die on SIGTERM after the handler is installed.
        "platform/signals.rs",
    ];
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(files.len() > 50, "found the source tree");
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let rel = file.to_string_lossy().replace('\\', "/");
        if text.contains(&needle) && !exempt.iter().any(|e| rel.ends_with(e)) {
            panic!("{rel} spawns a process; route it through web_catalog::tools");
        }
    }
}

#[test]
fn a_directory_is_named_alone_to_each_extractor() {
    let (a, d) = (Path::new("/p/a"), Path::new("/out"));
    let files = members(&["x/y.clap"]);
    let dirs = members(&["x/B.clap"]);
    let inv = tar_extract(a, &files, &dirs, d).unwrap();
    let tar = argv(&inv);
    assert_eq!(&tar[tar.len() - 2..], ["x/y.clap", "x/B.clap"]);
    let inv = unzip_extract(a, &files, &dirs, d).unwrap();
    let zip = argv(&inv);
    assert_eq!(
        zip,
        ["-o", "-qq", "/p/a", "x/y.clap", "x/B.clap/*", "-d", "/out"]
    );
    let inv = sevenz_extract(a, &files, &dirs, d).unwrap();
    let sevenz = argv(&inv);
    assert_eq!(
        sevenz,
        ["x", "-y", "-o/out", "/p/a", "x/y.clap", "x/B.clap"]
    );
    assert!(unzip_extract(a, &[], &members(&["x/B[1].clap"]), d).is_err());
}

#[test]
fn pkexec_runs_the_script_through_sh_as_one_argument() {
    let inv = Invocation::pkexec_sh("echo a; echo b");
    assert_eq!(argv(&inv), ["/bin/sh", "-c", "echo a; echo b"]);
    assert_eq!(inv.tool.program(), "pkexec");
    assert!(!Tool::ALL.contains(&Tool::Pkexec), "not a catalogue tool");
}

#[test]
fn candidate_names_for_the_three_systems() {
    assert_eq!(candidate_names(Os::Linux, "tar"), ["tar"]);
    assert_eq!(candidate_names(Os::MacOs, "tar"), ["tar"]);
    assert_eq!(
        candidate_names(Os::Windows, "7z"),
        ["7z.exe", "7z.cmd", "7z.bat"]
    );
}

#[test]
fn a_folder_opens_in_each_systems_file_manager() {
    assert_eq!(file_manager_program(Os::Linux), "xdg-open");
    assert_eq!(file_manager_program(Os::MacOs), "open");
    assert_eq!(file_manager_program(Os::Windows), "explorer");
    assert_eq!(Tool::FileManager.program(), "xdg-open");
    assert!(
        !Tool::ALL.contains(&Tool::FileManager),
        "not a catalogue tool"
    );
}
