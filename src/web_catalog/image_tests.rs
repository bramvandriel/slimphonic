//! Tests for `images.rs`: a fake `curl` copies a fixture the test wrote with the real encoders;
//! the hostile files are written by hand. Nothing reaches the network or the real cache.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use super::images::*;
use super::tools::{Tool, ToolCtx};
use super::tools_tests::FakeTools;
use test_tmp::TestDir;

const URL: &str = "https://open-audio-stack.github.io/x.jpg";

fn ctx(fakes: &FakeTools) -> ToolCtx {
    ToolCtx {
        path: Some(fakes.path_env()),
        cancel: Arc::new(AtomicBool::new(false)),
    }
}

/// A curl that copies `fixture` to the `-o` file.
fn serving(fixture: &Path) -> FakeTools {
    FakeTools::new().script(
        Tool::Curl,
        &format!(
            "out=\"\"\nwhile [ $# -gt 0 ]; do [ \"$1\" = \"-o\" ] && out=\"$2\"; shift; done\n\
             cp '{}' \"$out\"\necho \"200 $out\"",
            fixture.display()
        ),
    )
}

fn write_png(path: &Path, w: u32, h: u32) {
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 60, 255]));
    img.save_with_format(path, image::ImageFormat::Png).unwrap();
}

fn write_jpeg(path: &Path, w: u32, h: u32) {
    let img = image::RgbImage::from_pixel(w, h, image::Rgb([30, 120, 200]));
    img.save_with_format(path, image::ImageFormat::Jpeg)
        .unwrap();
}

fn sha_hex(path: &Path) -> String {
    Sha256::digest(std::fs::read(path).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A JPEG that claims `w` x `h` and stops: just SOI, a baseline frame header and EOI.
fn jpeg_claiming(w: u16, h: u16) -> Vec<u8> {
    let mut b = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08];
    b.extend(h.to_be_bytes());
    b.extend(w.to_be_bytes());
    b.extend([3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    b.extend([0xFF, 0xD9]);
    b
}

struct Rig {
    tmp: TestDir,
    cache: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let tmp = TestDir::new("slim-tools");
        let cache = tmp.path().join("cache");
        Rig { tmp, cache }
    }

    fn fixture(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn files_left(&self) -> usize {
        std::fs::read_dir(&self.cache)
            .map(|d| d.flatten().count())
            .unwrap_or(0)
    }
}

#[test]
fn a_png_arrives_as_rgba_with_its_dimensions() {
    let rig = Rig::new();
    let fixture = rig.fixture("a.png");
    write_png(&fixture, 64, 32);
    let fakes = serving(&fixture);
    let image = fetch(&ctx(&fakes), &rig.cache, URL, None).unwrap();
    assert_eq!((image.width, image.height), (64, 32));
    assert_eq!(image.rgba.len(), 64 * 32 * 4);
    assert_eq!(&image.rgba[..4], &[200, 30, 60, 255]);
}

#[test]
fn a_jpeg_arrives_as_rgba_with_its_dimensions() {
    let rig = Rig::new();
    let fixture = rig.fixture("a.jpg");
    write_jpeg(&fixture, 48, 48);
    let fakes = serving(&fixture);
    let image = fetch(&ctx(&fakes), &rig.cache, URL, None).unwrap();
    assert_eq!((image.width, image.height), (48, 48));
    assert_eq!(image.rgba.len(), 48 * 48 * 4);
    assert_eq!(image.rgba[3], 255);
}

#[test]
fn a_large_picture_is_brought_down_to_512_on_its_long_side() {
    let rig = Rig::new();
    let fixture = rig.fixture("big.png");
    write_png(&fixture, 2000, 1000);
    let fakes = serving(&fixture);
    let image = fetch(&ctx(&fakes), &rig.cache, URL, None).unwrap();
    assert_eq!((image.width, image.height), (512, 256));
    assert_eq!(image.rgba.len(), 512 * 256 * 4);
}

#[test]
fn a_matching_sha256_is_accepted_and_a_wrong_one_fails_and_leaves_no_cache_file() {
    let rig = Rig::new();
    let fixture = rig.fixture("a.png");
    write_png(&fixture, 8, 8);
    let fakes = serving(&fixture);
    let good = sha_hex(&fixture);
    assert!(fetch(&ctx(&fakes), &rig.cache, URL, Some(&good)).is_ok());

    let other = Rig::new();
    let err = fetch(&ctx(&fakes), &other.cache, URL, Some(&"0".repeat(64))).unwrap_err();
    assert!(err.contains("corrupted"), "{err}");
    assert_eq!(other.files_left(), 0, "nothing stays behind");
}

#[test]
fn a_cached_file_is_decoded_without_running_curl() {
    let rig = Rig::new();
    let fixture = rig.fixture("a.png");
    write_png(&fixture, 16, 16);
    let fakes = serving(&fixture);
    fetch(&ctx(&fakes), &rig.cache, URL, None).unwrap();
    assert!(cached_path(&rig.cache, URL).is_file());

    let loud = FakeTools::new().script(Tool::Curl, "echo 'curl must not run' >&2\nexit 1");
    let again = fetch(&ctx(&loud), &rig.cache, URL, None).unwrap();
    assert_eq!((again.width, again.height), (16, 16));
}

#[test]
fn the_cache_name_is_the_sha256_of_the_url() {
    let path = cached_path(Path::new("/c"), "abc");
    assert_eq!(
        path,
        Path::new("/c/ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad.jpg")
    );
}

#[test]
fn hostile_files_give_an_error_and_never_a_panic() {
    let rig = Rig::new();
    let random: Vec<u8> = (0..4096u32)
        .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
        .collect();
    let png = rig.fixture("whole.png");
    write_png(&png, 32, 32);
    let mut truncated = std::fs::read(&png).unwrap();
    truncated.truncate(truncated.len() / 2);
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("random bytes", random),
        ("zero bytes", Vec::new()),
        ("a jpeg claiming 20000 x 20000", jpeg_claiming(20000, 20000)),
        ("a jpeg claiming 0 x 0", jpeg_claiming(0, 0)),
        ("a truncated png", truncated),
        ("html", b"<html>not found</html>".to_vec()),
    ];
    for (what, bytes) in cases {
        let case = Rig::new();
        let fixture = case.fixture("bad.bin");
        std::fs::write(&fixture, bytes).unwrap();
        let fakes = serving(&fixture);
        let result = fetch(&ctx(&fakes), &case.cache, URL, None);
        assert!(result.is_err(), "{what} should fail");
        assert_eq!(case.files_left(), 0, "{what} must not stay in the cache");
    }
}

#[test]
fn a_picture_declaring_more_than_the_limit_is_refused_before_decoding() {
    let rig = Rig::new();
    let fixture = rig.fixture("wide.png");
    write_png(&fixture, MAX_DECODE_SIDE + 1, 1);
    let err = decode_file(&fixture).unwrap_err();
    assert!(err.contains("could not be read"), "{err}");
}

#[test]
fn a_failed_download_is_an_error_and_leaves_no_part_file() {
    let rig = Rig::new();
    let fakes = FakeTools::new().script(
        Tool::Curl,
        "out=\"\"\nwhile [ $# -gt 0 ]; do [ \"$1\" = \"-o\" ] && out=\"$2\"; shift; done\n\
         echo partial > \"$out\"\necho 'curl: (22) 404' >&2\nexit 22",
    );
    assert!(fetch(&ctx(&fakes), &rig.cache, URL, None).is_err());
    assert_eq!(rig.files_left(), 0);
}

#[test]
fn eviction_keeps_the_newest_files_under_the_limit() {
    let rig = Rig::new();
    std::fs::create_dir_all(&rig.cache).unwrap();
    let now = SystemTime::now();
    let mut paths = Vec::new();
    for (i, age_secs) in [300u64, 200, 100, 0].into_iter().enumerate() {
        let path = rig.cache.join(format!("{i}.jpg"));
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(10).unwrap();
        file.set_modified(now - Duration::from_secs(age_secs))
            .unwrap();
        paths.push(path);
    }
    std::fs::write(rig.cache.join("x.jpg.part"), vec![0u8; 100]).unwrap();
    evict_to(&rig.cache, &paths[3], 25);
    let left: Vec<bool> = paths.iter().map(|p| p.exists()).collect();
    assert_eq!(left, [false, false, true, true]);
    assert!(
        rig.cache.join("x.jpg.part").exists(),
        "partial downloads are not counted"
    );
}

#[test]
fn the_constants_are_the_planned_ones() {
    assert_eq!(MAX_DOWNLOAD_BYTES, 8 * 1024 * 1024);
    assert_eq!(MAX_SIDE, 512);
    assert_eq!(CACHE_BYTES, 32 * 1024 * 1024);
    assert_eq!(MAX_DECODE_SIDE, 4096);
    assert_eq!(MAX_DECODE_ALLOC, 64 * 1024 * 1024);
}

#[test]
fn the_cache_lives_under_the_user_cache_dir() {
    if let Some(dir) = cache_dir() {
        assert!(dir.ends_with("slimphonic/web/images"));
    }
}
