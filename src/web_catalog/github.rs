//! The inspector's "Refresh": a live GitHub snapshot (stars, last push, latest release) from two
//! unauthenticated API calls through curl. Only ever run by a click, and the result is kept in
//! memory for the session. Imports no egui.
//!
//! `plans/20261009.WebPluginCatalog.md` section 2.6.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::manifest::Snapshot;
use super::tools::{self, CurlApiGet, ToolCtx};

/// A second Refresh within this does nothing: the unauthenticated limit is 60 calls an hour
/// for the whole machine, and two are spent per click.
pub(crate) const REFRESH_INTERVAL: Duration = Duration::from_secs(24 * 3600);
/// A reply bigger than this is refused; the real ones are a few KB.
pub(crate) const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;

pub(crate) const RATE_LIMITED: &str = "GitHub's rate limit for unauthenticated requests is used \
     up; try again in an hour";

/// Whether a click should fetch: nothing yet, or the last fetch is a day old.
pub(crate) fn refresh_allowed(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|at| now.saturating_duration_since(at) >= REFRESH_INTERVAL)
}

/// A name GitHub could have issued; keeps the URL we build free of anything else.
fn plain_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

#[derive(Deserialize)]
struct RepoReply {
    stargazers_count: Option<u32>,
    pushed_at: Option<String>,
}

#[derive(Deserialize)]
struct ReleaseReply {
    tag_name: String,
}

/// What one call came back with.
struct Response {
    status: u16,
    body: Vec<u8>,
}

/// Runs the two calls. `today` ("2026-10-09") becomes the snapshot's `at`; the body and header
/// files go into a folder of `catalog_id`'s own under `scratch`, as two look-ups may run at once.
pub(crate) fn fetch_snapshot(
    ctx: &ToolCtx,
    scratch: &Path,
    catalog_id: &str,
    owner: &str,
    repo: &str,
    today: &str,
) -> Result<Snapshot, String> {
    if !plain_name(owner) || !plain_name(repo) {
        return Err("the repository name is not valid".into());
    }
    let work = &scratch.join(catalog_id);
    std::fs::create_dir_all(work).map_err(|e| format!("{}: {e}", work.display()))?;
    let base = format!("https://api.github.com/repos/{owner}/{repo}");
    let repo_reply: RepoReply = {
        let r = get(ctx, work, &base)?;
        check_status(&r, "the repository")?;
        parse(&r.body)?
    };
    let release = get(ctx, work, &format!("{base}/releases/latest"))?;
    // A repository that never made a release answers 404 here; that is not a failure.
    let latest_release = if release.status == 404 {
        "none".to_string()
    } else {
        check_status(&release, "the latest release")?;
        parse::<ReleaseReply>(&release.body)?.tag_name
    };
    Ok(Snapshot {
        stars: repo_reply.stargazers_count,
        pushed_at: repo_reply.pushed_at,
        latest_release,
        at: today.to_string(),
    })
}

fn get(ctx: &ToolCtx, work: &Path, url: &str) -> Result<Response, String> {
    let body_path = work.join("body.json");
    let header_path = work.join("headers.txt");
    let _ = std::fs::remove_file(&body_path);
    let _ = std::fs::remove_file(&header_path);
    let inv = tools::curl_api_get(&CurlApiGet {
        url,
        body: &body_path,
        headers: &header_path,
        max_bytes: MAX_RESPONSE_BYTES,
    })
    .map_err(|e| e.to_string())?;
    let out = ctx.run(inv).map_err(|e| e.to_string())?;
    let status: u16 = out
        .stdout
        .trim()
        .parse()
        .map_err(|_| "GitHub's answer could not be read".to_string())?;
    // Bounded again here: curl only knows the size beforehand when the server says it.
    let mut body = Vec::new();
    if let Ok(file) = std::fs::File::open(&body_path) {
        file.take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut body)
            .map_err(|e| e.to_string())?;
    }
    if body.len() as u64 > MAX_RESPONSE_BYTES {
        return Err("GitHub's answer was larger than expected".into());
    }
    let headers = std::fs::read_to_string(&header_path).unwrap_or_default();
    let status = if rate_limited(status, &headers) {
        429
    } else {
        status
    };
    Ok(Response { status, body })
}

/// A refusal because the hourly allowance is spent (as opposed to any other 403).
fn rate_limited(status: u16, headers: &str) -> bool {
    matches!(status, 403 | 429)
        && headers.lines().any(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.trim().eq_ignore_ascii_case("x-ratelimit-remaining") && value.trim() == "0"
            })
        })
}

fn check_status(r: &Response, what: &str) -> Result<(), String> {
    match r.status {
        200 => Ok(()),
        429 => Err(RATE_LIMITED.into()),
        404 => Err(format!("GitHub has no record of {what}")),
        other => Err(format!("GitHub answered {other} for {what}")),
    }
}

fn parse<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, String> {
    serde_json::from_slice(body).map_err(|_| "GitHub's answer was not what was expected".into())
}
