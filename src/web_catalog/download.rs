//! Fetching the archive with the system `curl` (through `tools.rs`, the one process spawner)
//! and checking it against the catalogue's sha256.
//!
//! curl runs on a scoped thread inside `tools::run`; this thread polls the growing `.part`
//! file. That one loop gives progress, the size kill-switch (Content-Length may be absent, so
//! curl's own `--max-filesize` is not enough) and cancellation: the poll sets the flag
//! `tools::run` watches, which kills and reaps curl. A partial download stays as `<dest>.part`
//! and the next attempt resumes it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::install::InstallError;
use super::tools::{self, CurlDownload, ToolCtx, ToolError};

/// How often progress is reported and the file is measured.
pub(crate) const POLL: Duration = Duration::from_millis(250);
/// How often the loop looks at the cancel flag, so a cancel does not wait for a poll.
const TICK: Duration = Duration::from_millis(25);
/// The download may be this much over the declared size (percent), plus the slack below.
const SIZE_MARGIN_PERCENT: u64 = 105;
const SIZE_SLACK_BYTES: u64 = 1024 * 1024;

/// The largest file we accept for an asset declared as `size_bytes`.
pub(crate) fn max_download_bytes(size_bytes: u64) -> u64 {
    size_bytes.saturating_mul(SIZE_MARGIN_PERCENT) / 100 + SIZE_SLACK_BYTES
}

pub(crate) struct Download<'a> {
    pub url: &'a str,
    pub dest: &'a Path,
    pub size_bytes: u64,
    /// The hosts the download may end on after redirects (`InstallKind::asset_hosts`); empty
    /// for any https host, where a hash the caller requires says whether it is the file.
    pub hosts: &'a [&'a str],
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// Downloads `req.url` to `req.dest` (via `<dest>.part`, renamed when complete), reporting the
/// bytes so far to `progress`. Cancelling through `ctx.cancel` ends it with
/// `InstallError::Cancelled` and keeps the partial file for a later resume.
pub(crate) fn download(
    ctx: &ToolCtx,
    req: &Download,
    progress: &dyn Fn(u64),
) -> Result<(), InstallError> {
    let part = part_path(req.dest);
    let max_bytes = max_download_bytes(req.size_bytes);
    let existing = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if existing > max_bytes {
        let _ = std::fs::remove_file(&part);
    }
    let resume = existing > 0 && existing <= max_bytes;
    let curl = tools::curl_download(&CurlDownload {
        url: req.url,
        dest: &part,
        max_bytes,
        resume,
    })
    .map_err(|e| InstallError::Failed(e.to_string()))?;

    // The flag curl is killed through: set by a cancel or by the size kill-switch.
    let kill = Arc::new(AtomicBool::new(false));
    let curl_ctx = ToolCtx {
        path: ctx.path.clone(),
        cancel: kill.clone(),
    };
    let too_big = AtomicBool::new(false);

    let outcome = std::thread::scope(|scope| {
        // no settings on this thread: runs curl on the paths it is given
        let worker = scope.spawn(|| curl_ctx.run(curl));
        let mut last_poll = Instant::now() - POLL;
        while !worker.is_finished() {
            if ctx.cancel.load(Ordering::Relaxed) {
                kill.store(true, Ordering::Relaxed);
            }
            if last_poll.elapsed() >= POLL {
                last_poll = Instant::now();
                let len = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
                progress(len);
                if len > max_bytes {
                    too_big.store(true, Ordering::Relaxed);
                    kill.store(true, Ordering::Relaxed);
                }
            }
            std::thread::sleep(TICK);
        }
        worker.join()
    });

    let out = match outcome {
        Ok(Ok(out)) => out,
        Ok(Err(ToolError::Cancelled)) if too_big.load(Ordering::Relaxed) => {
            let _ = std::fs::remove_file(&part);
            return Err(InstallError::Failed(
                "the file is larger than the catalogue says; the catalogue may be out of date"
                    .into(),
            ));
        }
        Ok(Err(ToolError::Cancelled)) => return Err(InstallError::Cancelled),
        Ok(Err(e)) if resume && resume_refused(&e) => {
            // The server cannot continue this file: the next try starts it over.
            let _ = std::fs::remove_file(&part);
            return Err(InstallError::Failed(e.to_string()));
        }
        Ok(Err(e)) => return Err(InstallError::Failed(e.to_string())),
        Err(_) => return Err(InstallError::Failed("the download thread panicked".into())),
    };
    if let Some(why) = redirect_problem(&out.stdout, req.hosts) {
        let _ = std::fs::remove_file(&part);
        return Err(InstallError::Failed(why));
    }
    let len = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    progress(len);
    crate::platform::fs::rename_when_free(&part, req.dest)
        .map_err(|e| InstallError::Failed(format!("{}: {e}", req.dest.display())))
}

/// Whether curl failed because the server cannot resume the file (exit 33 range error, 36 bad
/// resume): retrying the same partial file would fail the same way forever.
fn resume_refused(e: &ToolError) -> bool {
    matches!(
        e,
        ToolError::Failed {
            tool: tools::Tool::Curl,
            code: Some(33 | 36),
            ..
        }
    )
}

/// curl's `-w` output is `<http code> <final url>`; a redirect may only have ended on an
/// allowed host (curl's `--proto-redir` already limits the scheme to https, and
/// `--max-redirs` the hops).
fn redirect_problem(stdout: &str, hosts: &[&str]) -> Option<String> {
    let Some(url) = stdout.split_whitespace().nth(1) else {
        return Some("the download server's answer could not be checked".into());
    };
    let host = url
        .strip_prefix("https://")
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or(""));
    match host {
        Some(h) if hosts.is_empty() || hosts.contains(&h) => None,
        _ => Some(format!(
            "the download was redirected to an unexpected place: {url}"
        )),
    }
}

/// `path`'s SHA-256 as lowercase hex, streamed.
pub(crate) fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Streams `path` through SHA-256 and compares with `expected` (lowercase hex). A mismatch
/// deletes the file. On a rolling release tag the usual cause is an upstream file that was
/// replaced since the catalogue was made.
pub(crate) fn verify_sha256(path: &Path, expected: &str, rolling_tag: bool) -> Result<(), String> {
    let actual = sha256_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if actual.eq_ignore_ascii_case(expected) {
        return Ok(());
    }
    let _ = std::fs::remove_file(path);
    Err(if rolling_tag {
        "checksum mismatch: the catalogue may be out of date".to_string()
    } else {
        "the download was corrupted".to_string()
    })
}
