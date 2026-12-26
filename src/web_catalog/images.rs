//! A catalogue entry's picture: fetched with curl, cached on disk, decoded on the worker thread
//! into plain RGBA. The GUI only wraps the pixels in a texture (`app_web_catalog.rs`); a
//! picture that cannot be fetched or decoded is simply absent, and the inspector keeps its
//! placeholder. The files are foreign input, so every limit is set before decoding starts.
//!
//! Imports no egui. `plans/20261009.WebPluginCatalog.md` section 2.3.

use std::io::BufReader;
use std::path::{Path, PathBuf};

use image::{ImageReader, Limits};
use sha2::{Digest, Sha256};

use super::download::verify_sha256;
use super::install::{collect_cached_files, evict_oldest_first};
use super::tools::{self, CurlDownload, ToolCtx};
use crate::load_safety::load_guarded;

/// The most a picture download may be (curl's `--max-filesize` and a check after).
pub(crate) const MAX_DOWNLOAD_BYTES: u64 = 8 * 1024 * 1024;
/// A picture is small: a server that keeps sending without a Content-Length (so curl's own size
/// limit never fires) is stopped by time, not by the disk filling.
const FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// A decoded picture's long side is brought down to this.
pub(crate) const MAX_SIDE: u32 = 512;
/// The cache folder is trimmed, oldest first, to this.
pub(crate) const CACHE_BYTES: u64 = 32 * 1024 * 1024;
/// A picture declaring more than this in either direction is refused before it is decoded.
pub(crate) const MAX_DECODE_SIDE: u32 = 4096;
/// The decoder may not allocate more than this.
pub(crate) const MAX_DECODE_ALLOC: u64 = 64 * 1024 * 1024;

/// Plain pixels, ready for `egui::ColorImage::from_rgba_unmultiplied`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for DecodedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DecodedImage({}x{})", self.width, self.height)
    }
}

/// `<cache dir>/slimphonic/web/images`, or `None` on a machine with no cache directory.
pub(crate) fn cache_dir() -> Option<PathBuf> {
    dirs::cache_dir().map(|d| d.join("slimphonic").join("web").join("images"))
}

/// Where `url`'s file lives in `dir`: named by the URL's hash, so a path never comes from
/// foreign text. The extension is only a label; the decoder looks at the content.
pub(crate) fn cached_path(dir: &Path, url: &str) -> PathBuf {
    let hash: String = Sha256::digest(url.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    dir.join(format!("{hash}.jpg"))
}

/// The picture for `url`: from the cache when it is there, else downloaded (checked against
/// `expected_sha256` when the catalogue pins one), cached and decoded.
pub(crate) fn fetch(
    ctx: &ToolCtx,
    dir: &Path,
    url: &str,
    expected_sha256: Option<&str>,
) -> Result<DecodedImage, String> {
    let path = cached_path(dir, url);
    if path.is_file() {
        match decode_file(&path) {
            Ok(image) => return Ok(image),
            // A damaged cache file is fetched again, once.
            Err(_) => {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut part_name = path.file_name().unwrap_or_default().to_os_string();
    part_name.push(".part");
    let part = path.with_file_name(part_name);
    let _ = std::fs::remove_file(&part);

    let curl = tools::curl_download(&CurlDownload {
        url,
        dest: &part,
        max_bytes: MAX_DOWNLOAD_BYTES,
        resume: false,
    })
    .map_err(|e| e.to_string())?
    .with_timeout(FETCH_TIMEOUT);
    if let Err(e) = ctx.run(curl) {
        let _ = std::fs::remove_file(&part);
        return Err(e.to_string());
    }
    // curl only knows the size beforehand when the server says it.
    let len = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if len > MAX_DOWNLOAD_BYTES {
        let _ = std::fs::remove_file(&part);
        return Err("the picture is larger than 8 MB".into());
    }
    if let Some(expected) = expected_sha256.filter(|s| !s.is_empty()) {
        verify_sha256(&part, expected, false)?;
    }
    // Decoded before it is kept: garbage never enters the cache.
    let image = decode_file(&part).inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })?;
    crate::platform::fs::rename_when_free(&part, &path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    evict(dir, &path);
    Ok(image)
}

/// Trims the cache to `CACHE_BYTES`, oldest first, never the file just written.
pub(crate) fn evict(dir: &Path, keep: &Path) {
    evict_to(dir, keep, CACHE_BYTES);
}

pub(crate) fn evict_to(dir: &Path, keep: &Path, limit: u64) {
    let mut files = Vec::new();
    collect_cached_files(dir, &mut files);
    evict_oldest_first(files, keep, limit);
}

/// Decodes a PNG or JPEG file into at most `MAX_SIDE` pixels on its long side. Never panics:
/// a decoder bug on hostile bytes comes back as an `Err`.
pub(crate) fn decode_file(path: &Path) -> Result<DecodedImage, String> {
    load_guarded(|| {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut reader = ImageReader::new(BufReader::new(file))
            .with_guessed_format()
            .map_err(|e| e.to_string())?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_DECODE_SIDE);
        limits.max_image_height = Some(MAX_DECODE_SIDE);
        limits.max_alloc = Some(MAX_DECODE_ALLOC);
        reader.limits(limits);
        let mut image = reader
            .decode()
            .map_err(|e| format!("the picture could not be read: {e}"))?;
        if image.width() == 0 || image.height() == 0 {
            return Err("the picture is empty".into());
        }
        if image.width().max(image.height()) > MAX_SIDE {
            image = image.thumbnail(MAX_SIDE, MAX_SIDE);
        }
        let rgba = image.to_rgba8();
        Ok(DecodedImage {
            width: rgba.width(),
            height: rgba.height(),
            rgba: rgba.into_raw(),
        })
    })
}
