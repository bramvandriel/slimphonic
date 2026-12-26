//! The signed catalogue refresh: a newer manifest for this system (`linux.json`,
//! `windows.json`) from the public catalogue repo, taken only when its minisign signature
//! verifies against the key below and it passes the same `validate` as the embedded one.
//! Anything else keeps the catalogue in use. The verified bytes and their signature are
//! cached, and the cache is verified again on every start.
//! Imports no egui; the worker runs `fetch_and_check`, the GUI side only applies the result.
//!
//! `plans/done/20261009.WebPluginCatalog.md`, decision 6 and C13.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use minisign_verify::{Error as SignatureError, PublicKey, Signature};

use super::manifest::{self, Catalog, Validated};
use super::tools::{self, CurlApiGet, ToolCtx};
use crate::load_safety::load_guarded;
use crate::platform::fs::{write_atomic, Durability};
use crate::platform::os::Os;

/// Bram's catalogue signing key (id 97C258F2D52E3872). The secret half is offline with Bram;
/// a manifest it did not sign is never used.
pub(crate) const PUBLIC_KEY: &str = "RWRyOC7V8ljCl6LjPEZvukjQk44YosUwsiTvHoJGaD8xVPvOJPII78/b";

/// The public catalogue repo's files, one manifest and signature per system.
pub(crate) const REPO_URL: &str =
    "https://raw.githubusercontent.com/bramvandriel/slimphonic-catalog/main/";

/// The real manifest is about 200 KB; ten times that is still a manifest.
pub(crate) const MAX_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;
/// A minisign signature file is about 300 bytes.
pub(crate) const MAX_SIGNATURE_BYTES: u64 = 1024;
/// At most one check a day, across runs (the stamp file's time).
pub(crate) const REFRESH_INTERVAL: Duration = Duration::from_secs(24 * 3600);

/// Touched after every answered check, so the next run knows when the last one was.
const STAMP_FILE: &str = "last-check";

/// Where the refresh looks and what it trusts; tests point it at fixtures and a fake curl.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RefreshSource {
    /// The cache folder: the verified manifest, its signature and the stamp.
    pub dir: PathBuf,
    /// The minisign public key, base64.
    pub key: String,
    /// The folder the two files are fetched from, ending in `/`.
    pub base_url: String,
    /// The manifest's name there and in the cache.
    pub file: &'static str,
    /// A `$PATH` for curl, replacing the real one (tests put a fake there).
    pub tool_path: Option<OsString>,
}

impl RefreshSource {
    /// The manifest's signature, beside it.
    fn signature_file(&self) -> String {
        format!("{}.minisig", self.file)
    }

    /// The public repo and Bram's key; `None` when the machine has no cache folder or the
    /// system no catalogue.
    pub(crate) fn production() -> Option<Self> {
        Some(RefreshSource {
            dir: dirs::cache_dir()?
                .join("slimphonic")
                .join("web")
                .join("catalog"),
            key: PUBLIC_KEY.to_string(),
            base_url: REPO_URL.to_string(),
            file: super::catalogue_on(Os::CURRENT)?.file,
            tool_path: None,
        })
    }
}

/// How one check ended. Only `Refused` is shown on the Status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Verified, checked and cached: the manifest's text, for the GUI to install.
    Updated(String),
    /// Nothing newer than the catalogue in use is published.
    UpToDate,
    /// No signature is published: a normal state until Bram signs one.
    Unsigned,
    /// The network or the server failed; tried again on a later day.
    Unreachable(String),
    /// Tampered, signed by another key, malformed or for a newer app.
    Refused(String),
}

/// Why a signed manifest is not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rejection {
    /// Its `generated_at` is not newer than that of the catalogue in use: an app newer than
    /// the last signed list is a normal state, and an old list replayed is not taken either.
    UpToDate,
    Refused(String),
}

/// Parses a base64 minisign public key (the second line of a `.pub` file).
pub(crate) fn public_key(base64: &str) -> Result<PublicKey, String> {
    PublicKey::from_base64(base64).map_err(|e| format!("the catalogue key is unusable: {e}"))
}

/// The whole acceptance rule over bytes already in hand: the signature over the exact bytes
/// (prehashed or legacy), then `validate`, then the app version, then newer than `current`.
pub(crate) fn check(
    manifest: &[u8],
    signature: &[u8],
    key: &PublicKey,
    current_generated_at: &str,
    app_version: &str,
) -> Result<Validated<Catalog>, Rejection> {
    let refused = |why: &str| Rejection::Refused(why.to_string());
    let signature = std::str::from_utf8(signature)
        .ok()
        .and_then(|text| Signature::decode(text).ok())
        .ok_or_else(|| refused("the signature file is malformed"))?;
    key.verify(manifest, &signature, true)
        .map_err(|e| match e {
            SignatureError::UnexpectedKeyId => refused("it is signed by an unknown key"),
            _ => refused("the signature does not match the file"),
        })?;
    let text = std::str::from_utf8(manifest).map_err(|_| refused("it is not text"))?;
    let catalog = load_guarded(|| {
        manifest::validate(text).map_err(|errors| {
            let more = errors.len() - 1;
            match more {
                0 => format!("it is invalid: {}", errors[0]),
                _ => format!("it is invalid: {} (and {more} more)", errors[0]),
            }
        })
    })
    .map_err(Rejection::Refused)?;
    let needed = manifest::parse_version(&catalog.min_app_version);
    let ours = manifest::parse_version(app_version);
    if needed.is_none() || ours.is_none() || needed > ours {
        return Err(Rejection::Refused(format!(
            "it needs Slimphonic {} or newer",
            catalog.min_app_version
        )));
    }
    // `validate` checked both are YYYY-MM-DD, which order as strings.
    if catalog.generated_at.as_str() > current_generated_at {
        Ok(catalog)
    } else {
        Err(Rejection::UpToDate)
    }
}

/// The cached copy, if it is still verified and newer than `current_generated_at` (the
/// embedded catalogue's). `Err` names a cache that fails its check: tampered or damaged.
pub(crate) fn load_cached(
    source: &RefreshSource,
    current_generated_at: &str,
    app_version: &str,
) -> Result<Option<Validated<Catalog>>, String> {
    let manifest_path = source.dir.join(source.file);
    if !manifest_path.exists() {
        return Ok(None);
    }
    let key = public_key(&source.key)?;
    let manifest = read_bounded(&manifest_path, MAX_MANIFEST_BYTES)?;
    let signature = read_bounded(
        &source.dir.join(source.signature_file()),
        MAX_SIGNATURE_BYTES,
    )?;
    match check(
        &manifest,
        &signature,
        &key,
        current_generated_at,
        app_version,
    ) {
        Ok(catalog) => Ok(Some(catalog)),
        // A copy no newer than the embedded one (the app was updated since) is just stale.
        Err(Rejection::UpToDate) => Ok(None),
        Err(Rejection::Refused(why)) => Err(format!("the cached catalogue is refused: {why}")),
    }
}

/// When the last answered check was, from the stamp file.
pub(crate) fn last_check(source: &RefreshSource) -> Option<SystemTime> {
    std::fs::metadata(source.dir.join(STAMP_FILE))
        .and_then(|m| m.modified())
        .ok()
}

/// Whether a check is due: never checked, a day has passed, or the clock went backwards.
pub(crate) fn due(last: Option<SystemTime>, now: SystemTime) -> bool {
    last.is_none_or(|at| now.duration_since(at).is_ok_and(|d| d >= REFRESH_INTERVAL) || at > now)
}

/// Fetches the signature, then the manifest, checks them and caches an accepted pair. Run on
/// the worker; every failure comes back as an `Outcome`, never a partial cache.
pub(crate) fn fetch_and_check(
    ctx: &ToolCtx,
    source: &RefreshSource,
    current_generated_at: &str,
    app_version: &str,
) -> Outcome {
    let key = match public_key(&source.key) {
        Ok(key) => key,
        Err(why) => return Outcome::Refused(why),
    };
    let work = source.dir.join("download");
    if let Err(e) = std::fs::create_dir_all(&work) {
        return Outcome::Unreachable(format!("{}: {e}", work.display()));
    }
    let outcome = (|| {
        let signature_url = format!("{}{}", source.base_url, source.signature_file());
        let signature = get(ctx, &work, &signature_url, MAX_SIGNATURE_BYTES)?;
        match signature.status {
            200 => {}
            404 => return Ok(Outcome::Unsigned),
            other => return Err(format!("the server answered {other} for the signature")),
        }
        let manifest_url = format!("{}{}", source.base_url, source.file);
        let manifest = get(ctx, &work, &manifest_url, MAX_MANIFEST_BYTES)?;
        if manifest.status != 200 {
            return Err(format!(
                "the server answered {} for the catalogue",
                manifest.status
            ));
        }
        Ok(
            match check(
                &manifest.body,
                &signature.body,
                &key,
                current_generated_at,
                app_version,
            ) {
                Ok(_) => match store(source, &manifest.body, &signature.body) {
                    // `check` passed, so the bytes are UTF-8.
                    Ok(()) => Outcome::Updated(String::from_utf8_lossy(&manifest.body).into()),
                    Err(why) => Outcome::Unreachable(why),
                },
                Err(Rejection::UpToDate) => Outcome::UpToDate,
                Err(Rejection::Refused(why)) => Outcome::Refused(why),
            },
        )
    })()
    .unwrap_or_else(Outcome::Unreachable);
    let _ = std::fs::remove_dir_all(&work);
    if !matches!(outcome, Outcome::Unreachable(_)) {
        let _ = std::fs::write(source.dir.join(STAMP_FILE), b"");
    }
    outcome
}

/// Writes both files beside each other and renames them in; a crash between the two renames
/// leaves a pair that fails verification on the next start, which falls back to embedded.
fn store(source: &RefreshSource, manifest: &[u8], signature: &[u8]) -> Result<(), String> {
    let put = |name: &str, bytes: &[u8]| -> Result<(), String> {
        write_atomic(&source.dir.join(name), bytes, Durability::Unsynced)
            .map_err(|e| format!("couldn't cache the catalogue: {e}"))
    };
    put(&source.signature_file(), signature)?;
    put(source.file, manifest)
}

struct Response {
    status: u16,
    body: Vec<u8>,
}

fn get(ctx: &ToolCtx, work: &Path, url: &str, max_bytes: u64) -> Result<Response, String> {
    let body_path = work.join("body");
    let header_path = work.join("headers.txt");
    let _ = std::fs::remove_file(&body_path);
    let inv = tools::curl_api_get(&CurlApiGet {
        url,
        body: &body_path,
        headers: &header_path,
        max_bytes,
    })
    .map_err(|e| e.to_string())?;
    let out = ctx.run(inv).map_err(|e| e.to_string())?;
    let status: u16 = out
        .stdout
        .trim()
        .parse()
        .map_err(|_| "the server's answer could not be read".to_string())?;
    let body = if body_path.exists() {
        read_bounded(&body_path, max_bytes)?
    } else {
        Vec::new()
    };
    Ok(Response { status, body })
}

/// Bounded again here: curl only knows the size beforehand when the server says it.
fn read_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("{} is larger than expected", path.display()));
    }
    Ok(bytes)
}
