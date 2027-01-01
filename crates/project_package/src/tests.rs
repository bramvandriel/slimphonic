use super::*;
use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use test_tmp::TestDir;

fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    PathBuf::from(rel)
}

/// The tree every round trip uses: text, nesting, non-ASCII, spaces, empty, audio.
fn sample_tree(root: &Path) -> Vec<PathBuf> {
    let text = "{\"tempo\": 120}\n".repeat(200);
    let audio: Vec<u8> = (0..5000u32)
        .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
        .collect();
    vec![
        put(root, "project.json", text.as_bytes()),
        put(
            root,
            "plugins/state/effect_0.clapstate",
            b"state bytes state bytes state bytes",
        ),
        put(root, "samples/Kick Drum 01.wav", &audio),
        put(root, "samples/Sönde ünïcode.WAV", &audio),
        put(root, "samples/loop.FLAC", &audio),
        put(root, "empty.txt", b""),
        put(root, "midi/日本語.mid", b"MThd"),
    ]
}

/// Every file under `root` as relative name -> bytes.
fn read_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn tool_found(program: &str, probe: &[&str]) -> bool {
    let found = Command::new(program)
        .args(probe)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok();
    println!(
        "tool {program}: {}",
        if found {
            "found"
        } else {
            "not installed, test skipped"
        }
    );
    found
}

fn run(program: &str, args: &[&Path], cwd: &Path, flags: &[&str]) -> bool {
    Command::new(program)
        .args(flags)
        .args(args)
        .current_dir(cwd)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn a_tree_survives_a_round_trip_through_list_and_unpack() {
    let dir = TestDir::new("project_package_round");
    let root = dir.join("src");
    let files = sample_tree(&root);
    let package = dir.join("p.zip");
    write(&package, &root, &files).unwrap();

    let listed = list(&package).unwrap();
    let names: Vec<_> = listed.iter().map(|e| e.name.as_str()).collect();
    let expected: Vec<_> = files.iter().map(|f| f.to_str().unwrap()).collect();
    assert_eq!(
        names, expected,
        "entries keep the order given, named with `/`"
    );
    assert_eq!(listed[5].size, 0);

    let out = dir.join("out");
    let report = unpack(&package, &out).unwrap();
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    assert_eq!(read_tree(&out), read_tree(&root));
}

#[test]
fn audio_is_stored_and_other_files_are_deflated() {
    let dir = TestDir::new("project_package_methods");
    let root = dir.join("src");
    let files = sample_tree(&root);
    let package = dir.join("p.zip");
    write(&package, &root, &files).unwrap();
    let mut archive = open(&package).unwrap();
    for i in 0..archive.len() {
        let file = archive.by_index_raw(i).unwrap();
        let name = file.name().unwrap().into_owned();
        let audio = name.to_lowercase().ends_with(".wav") || name.ends_with(".FLAC");
        let method = file.compression();
        if audio {
            assert_eq!(method, CompressionMethod::Stored, "{name}");
        } else if file.size() > 0 {
            assert_eq!(method, CompressionMethod::Deflated, "{name}");
        }
    }
}

#[test]
fn writing_a_path_that_leaves_the_root_is_refused() {
    let dir = TestDir::new("project_package_refuse");
    for bad in ["../x", "/etc/passwd", ""] {
        let result = write(&dir.join("p.zip"), dir.path(), &[PathBuf::from(bad)]);
        assert!(result.is_err(), "{bad:?}");
    }
}

/// Each would be packed and then skipped by `unpack`, so a song would lose the file.
#[test]
#[cfg(unix)] // Windows makes neither.
fn writing_a_name_unpack_would_skip_is_refused() {
    let dir = TestDir::new("package_unsafe_names");
    for names in [&["Kick.wav", "kick.wav"][..], &["a\\b.wav"][..]] {
        let files: Vec<PathBuf> = names.iter().map(PathBuf::from).collect();
        for file in &files {
            std::fs::write(dir.join(file), b"x").unwrap();
        }
        let error = write(&dir.join("p.zip"), dir.path(), &files).expect_err("refused");
        assert!(
            error.to_string().starts_with(names[names.len() - 1]),
            "{error}"
        );
    }
}

#[test]
fn a_package_written_here_passes_unzip_and_unpacks_with_it() {
    if !tool_found("unzip", &["-v"]) {
        return;
    }
    let dir = TestDir::new("project_package_unzip");
    let root = dir.join("src");
    let files = sample_tree(&root);
    let package = dir.join("p.zip");
    write(&package, &root, &files).unwrap();
    assert!(run("unzip", &[&package], dir.path(), &["-t", "-q"]));
    let out = dir.join("out");
    std::fs::create_dir(&out).unwrap();
    assert!(run("unzip", &[&package], &out, &["-q"]));
    assert_eq!(read_tree(&out), read_tree(&root));
}

#[test]
fn a_package_written_here_passes_7z_and_unpacks_with_it() {
    if !tool_found("7z", &["i"]) {
        return;
    }
    let dir = TestDir::new("project_package_7z");
    let root = dir.join("src");
    let files = sample_tree(&root);
    let package = dir.join("p.zip");
    write(&package, &root, &files).unwrap();
    assert!(run("7z", &[&package], dir.path(), &["t", "-bd"]));
    let out = dir.join("out");
    let mut extract = Command::new("7z");
    extract
        .arg("x")
        .arg("-bd")
        .arg(format!("-o{}", out.display()))
        .arg(&package);
    assert!(extract.stdout(Stdio::null()).status().unwrap().success());
    assert_eq!(read_tree(&out), read_tree(&root));
}

#[test]
fn a_package_made_by_the_system_zip_unpacks_here() {
    if !tool_found("zip", &["-v"]) {
        return;
    }
    let dir = TestDir::new("project_package_syszip");
    let root = dir.join("src");
    sample_tree(&root);
    let package = dir.join("p.zip");
    assert!(run(
        "zip",
        &[&package, Path::new(".")],
        &root,
        &["-r", "-q"]
    ));
    let out = dir.join("out");
    let report = unpack(&package, &out).unwrap();
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    assert_eq!(read_tree(&out), read_tree(&root));
}

#[test]
fn a_package_made_by_7z_unpacks_here() {
    if !tool_found("7z", &["i"]) {
        return;
    }
    let dir = TestDir::new("project_package_7zmade");
    let root = dir.join("src");
    sample_tree(&root);
    let package = dir.join("p.zip");
    assert!(run(
        "7z",
        &[&package, Path::new(".")],
        &root,
        &["a", "-tzip", "-bd"]
    ));
    let out = dir.join("out");
    let report = unpack(&package, &out).unwrap();
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    assert_eq!(read_tree(&out), read_tree(&root));
}

// ---- Crafted packages ----

fn zip_bytes(entries: &[(&str, &[u8], SimpleFileOptions)]) -> Vec<u8> {
    let mut zip = ZipWriter::new(io::Cursor::new(Vec::new()));
    for (name, data, options) in entries {
        zip.start_file(*name, *options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn plain() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(CompressionMethod::Stored)
}

/// Unpacks `bytes` into a fresh folder; returns the report and the files that came out.
fn unpack_bytes(bytes: &[u8]) -> io::Result<(Report, BTreeMap<String, Vec<u8>>)> {
    let dir = TestDir::new("project_package_crafted");
    let package = dir.join("p.zip");
    std::fs::write(&package, bytes).unwrap();
    let out = dir.join("out");
    let report = unpack(&package, &out)?;
    Ok((report, read_tree(&out)))
}

fn skipped_with(entries: &[(&str, &[u8], SimpleFileOptions)]) -> Vec<(String, Skip)> {
    let (report, _) = unpack_bytes(&zip_bytes(entries)).unwrap();
    report.skipped
}

/// Offset of the header of `name`: the local one (`central` false) or the central directory's.
fn header(bytes: &[u8], name: &str, central: bool) -> usize {
    let (sig, name_at): (&[u8], usize) = if central {
        (b"PK\x01\x02", 46)
    } else {
        (b"PK\x03\x04", 30)
    };
    (0..bytes.len())
        .find(|&i| bytes[i..].starts_with(sig) && bytes[i + name_at..].starts_with(name.as_bytes()))
        .unwrap()
}

fn patch(bytes: &mut [u8], name: &str, local_at: usize, central_at: usize, value: &[u8]) {
    let l = header(bytes, name, false) + local_at;
    bytes[l..l + value.len()].copy_from_slice(value);
    let c = header(bytes, name, true) + central_at;
    bytes[c..c + value.len()].copy_from_slice(value);
}

#[test]
fn one_entry_is_read_without_unpacking_and_a_missing_one_is_none() {
    let dir = TestDir::new("slim_pkg_read_entry");
    let root = dir.path();
    let files = vec![
        put(root, "package.json", b"{\"save_serial\":3}"),
        put(root, "big.bin", &[7u8; 5000]),
    ];
    let package = root.join("p.slimphonic");
    write(&package, root, &files).unwrap();
    assert_eq!(
        read_entry(&package, "package.json", 100).unwrap(),
        Some(b"{\"save_serial\":3}".to_vec())
    );
    assert_eq!(read_entry(&package, "absent.json", 100).unwrap(), None);
    assert!(
        read_entry(&package, "big.bin", 100).is_err(),
        "over the limit"
    );
    assert!(read_entry(&root.join("nope.slimphonic"), "x", 1).is_err());
}

#[test]
fn an_unsafe_entry_name_is_skipped() {
    for name in [
        "../escape.txt",
        "a/../../escape.txt",
        "/etc/passwd",
        "C:/x.txt",
        "a\\b.txt",
        "",
    ] {
        let skipped = skipped_with(&[(name, b"x", plain()), ("fine.txt", b"y", plain())]);
        assert_eq!(
            skipped,
            vec![(name.to_string(), Skip::UnsafeName)],
            "{name:?}"
        );
    }
}

#[test]
fn a_skipped_name_writes_nothing_outside_the_folder() {
    let bytes = zip_bytes(&[("../escape.txt", b"x", plain())]);
    let dir = TestDir::new("project_package_escape");
    let package = dir.join("p.zip");
    std::fs::write(&package, bytes).unwrap();
    unpack(&package, &dir.join("out")).unwrap();
    assert!(!dir.join("escape.txt").exists());
}

#[test]
fn a_symlink_entry_is_skipped() {
    // Only an entry made by Unix has a Unix mode; the writer's default is the host's system.
    let link = plain()
        .system(zip::System::Unix)
        .external_attributes(0o120777 << 16);
    let skipped = skipped_with(&[("link", b"/etc/passwd", link)]);
    assert_eq!(skipped, vec![("link".to_string(), Skip::Symlink)]);
}

#[test]
fn an_encrypted_entry_is_skipped() {
    let mut bytes = zip_bytes(&[("secret.txt", b"x", plain())]);
    patch(&mut bytes, "secret.txt", 6, 8, &[1]);
    let (report, files) = unpack_bytes(&bytes).unwrap();
    assert_eq!(
        report.skipped,
        vec![("secret.txt".to_string(), Skip::Encrypted)]
    );
    assert!(files.is_empty());
}

#[test]
fn a_package_listing_a_name_twice_is_refused() {
    let mut bytes = zip_bytes(&[
        ("aa.txt", b"first", plain()),
        ("bb.txt", b"second", plain()),
    ]);
    // Both headers of the second entry get the first's name: same length, so no offset moves.
    let l = header(&bytes, "bb.txt", false) + 30;
    bytes[l..l + 6].copy_from_slice(b"aa.txt");
    let c = header(&bytes, "bb.txt", true) + 46;
    bytes[c..c + 6].copy_from_slice(b"aa.txt");
    let error = unpack_bytes(&bytes).unwrap_err();
    assert!(error.to_string().contains("twice"), "{error}");
}

#[test]
fn a_name_equal_to_an_earlier_one_ignoring_case_is_skipped() {
    let skipped = skipped_with(&[("Kick.wav", b"1", plain()), ("kick.WAV", b"2", plain())]);
    assert_eq!(
        skipped,
        vec![("kick.WAV".to_string(), Skip::DuplicateIgnoringCase)]
    );
}

#[test]
fn a_method_other_than_stored_or_deflate_is_skipped() {
    let mut bytes = zip_bytes(&[("odd.bin", b"x", plain())]);
    patch(&mut bytes, "odd.bin", 8, 10, &[12, 0]); // bzip2
    let (report, files) = unpack_bytes(&bytes).unwrap();
    assert_eq!(
        report.skipped,
        vec![("odd.bin".to_string(), Skip::UnsupportedMethod)]
    );
    assert!(files.is_empty());
}

#[test]
fn macos_metadata_is_skipped() {
    let skipped = skipped_with(&[
        ("__MACOSX/._a.txt", b"x", plain()),
        ("a.txt", b"y", plain()),
    ]);
    assert_eq!(
        skipped,
        vec![("__MACOSX/._a.txt".to_string(), Skip::MacosxMetadata)]
    );
}

#[test]
fn directory_entries_are_created() {
    let mut zip = ZipWriter::new(io::Cursor::new(Vec::new()));
    zip.add_directory("empty_folder/", plain()).unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    let dir = TestDir::new("project_package_dirs");
    let package = dir.join("p.zip");
    std::fs::write(&package, bytes).unwrap();
    let report = unpack(&package, &dir.join("out")).unwrap();
    assert!(report.skipped.is_empty());
    assert!(dir.join("out/empty_folder").is_dir());
}

#[test]
fn a_flipped_data_byte_fails_the_checksum_and_removes_the_file() {
    let mut bytes = zip_bytes(&[
        ("a.txt", b"hello world", plain()),
        ("b.txt", b"fine", plain()),
    ]);
    let at = header(&bytes, "a.txt", false) + 30 + "a.txt".len();
    bytes[at] ^= 0xff;
    let (report, files) = unpack_bytes(&bytes).unwrap();
    assert!(matches!(report.skipped.as_slice(), [(n, Skip::Corrupt(_))] if n == "a.txt"));
    assert_eq!(files.keys().collect::<Vec<_>>(), ["b.txt"]);
}

#[test]
fn a_lying_size_never_writes_more_than_stated() {
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let data = vec![b'a'; 10_000];
    let mut bytes = zip_bytes(&[("big.txt", &data, deflated)]);
    let c = header(&bytes, "big.txt", true) + 24;
    bytes[c..c + 4].copy_from_slice(&100u32.to_le_bytes());
    let (report, files) = unpack_bytes(&bytes).unwrap();
    assert!(matches!(report.skipped.as_slice(), [(n, Skip::Corrupt(_))] if n == "big.txt"));
    assert!(files.is_empty(), "the over-long file is removed");
}

#[test]
fn a_truncated_or_garbage_file_is_an_error_not_a_panic() {
    let bytes = zip_bytes(&[("a.txt", &[7u8; 3000], plain()), ("b.txt", b"b", plain())]);
    for cut in [0, 10, bytes.len() / 2, bytes.len() - 1] {
        assert!(unpack_bytes(&bytes[..cut]).is_err(), "cut at {cut}");
    }
    let mut state = 0x9e3779b97f4a7c15u64;
    let garbage: Vec<u8> = (0..4096)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect();
    assert!(unpack_bytes(&garbage).is_err());
    assert!(list(Path::new("/nonexistent/package.zip")).is_err());
}

#[test]
fn unpacking_into_a_folder_with_files_is_refused() {
    let dir = TestDir::new("project_package_busy");
    let package = dir.join("p.zip");
    std::fs::write(&package, zip_bytes(&[("a.txt", b"x", plain())])).unwrap();
    let out = dir.join("out");
    put(&out, "other.txt", b"mine");
    assert!(unpack(&package, &out).is_err());
    assert_eq!(std::fs::read(out.join("other.txt")).unwrap(), b"mine");
}

/// The plan's P0: about 150 MB of stored "audio" plus 200 small JSON files.
#[test]
#[ignore]
fn bench_pack_unpack() {
    use std::time::Instant;
    let dir = TestDir::new("project_package_bench");
    let root = dir.join("src");
    let mut state = 0x2545f4914f6cdd1du64;
    let mut files = Vec::new();
    for i in 0..6 {
        let audio: Vec<u8> = (0..25_000_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 24) as u8
            })
            .collect();
        files.push(put(&root, &format!("samples/take_{i}.wav"), &audio));
    }
    for i in 0..200 {
        let json = format!("{{\"track\": {i}, \"clips\": [{}]}}", "0.5, ".repeat(400));
        files.push(put(
            &root,
            &format!("state/track_{i}.json"),
            json.as_bytes(),
        ));
    }
    let package = dir.join("p.zip");
    let start = Instant::now();
    write(&package, &root, &files).unwrap();
    println!("pack: {:.2} s", start.elapsed().as_secs_f64());
    let start = Instant::now();
    let report = unpack(&package, &dir.join("out")).unwrap();
    println!("unpack: {:.2} s", start.elapsed().as_secs_f64());
    assert!(report.skipped.is_empty());
}
