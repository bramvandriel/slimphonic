//! Tests for `github.rs`: a fake `curl` answers each API URL from a fixture; no network.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::github::*;
use super::tools::{Tool, ToolCtx};
use super::tools_tests::FakeTools;
use test_tmp::TestDir;

const REPO_JSON: &str = r#"{"id": 1, "stargazers_count": 1234, "pushed_at": "2026-10-01T10:00:00Z",
    "forks": 3}"#;
const RELEASE_JSON: &str = r#"{"tag_name": "v2.5.0", "name": "Two five"}"#;

/// One canned answer: status, body, extra header lines (each ending in `\r\n`).
type Answer<'a> = (u16, &'a str, &'a str);

/// A curl that answers the releases URL with `release` and any other URL with `repo`.
fn fake(repo: Answer, release: Answer) -> FakeTools {
    let case = |(status, body, headers): Answer| {
        format!(
            "cat > \"$out\" <<'BODY'\n{body}\nBODY\n\
             printf 'HTTP/2 {status}\\r\\n{headers}\\r\\n' > \"$hdr\"\nprintf '{status}'"
        )
    };
    let script = format!(
        "out=\"\"; hdr=\"\"; url=\"\"\n\
         while [ $# -gt 0 ]; do\n\
           [ \"$1\" = \"-o\" ] && out=\"$2\"\n\
           [ \"$1\" = \"-D\" ] && hdr=\"$2\"\n\
           url=\"$1\"; shift\n\
         done\n\
         case \"$url\" in\n\
           */releases/latest)\n{}\n;;\n\
           *)\n{}\n;;\n\
         esac",
        case(release),
        case(repo),
    );
    FakeTools::new().script(Tool::Curl, &script)
}

fn ctx(fakes: &FakeTools) -> ToolCtx {
    ToolCtx {
        path: Some(fakes.path_env()),
        cancel: Arc::new(AtomicBool::new(false)),
    }
}

fn run(fakes: &FakeTools) -> Result<super::manifest::Snapshot, String> {
    let work = TestDir::new("slim-tools");
    run_in(fakes, work.path(), "some-plugin")
}

fn run_in(
    fakes: &FakeTools,
    work: &std::path::Path,
    id: &str,
) -> Result<super::manifest::Snapshot, String> {
    fetch_snapshot(
        &ctx(fakes),
        work,
        id,
        "some-owner",
        "some.repo",
        "2026-10-09",
    )
}

#[test]
fn two_entries_looked_up_keep_their_files_apart() {
    let fakes = fake((200, REPO_JSON, ""), (200, RELEASE_JSON, ""));
    let work = TestDir::new("slim-tools");
    for id in ["one", "two"] {
        run_in(&fakes, work.path(), id).unwrap();
        assert!(work.path().join(id).join("body.json").exists(), "{id}");
    }
}

#[test]
fn the_two_responses_become_a_snapshot() {
    let fakes = fake((200, REPO_JSON, ""), (200, RELEASE_JSON, ""));
    let snapshot = run(&fakes).unwrap();
    assert_eq!(snapshot.stars, Some(1234));
    assert_eq!(snapshot.pushed_at.as_deref(), Some("2026-10-01T10:00:00Z"));
    assert_eq!(snapshot.latest_release, "v2.5.0");
    assert_eq!(snapshot.at, "2026-10-09");
}

#[test]
fn a_repository_without_releases_reads_none() {
    let fakes = fake(
        (200, REPO_JSON, ""),
        (404, r#"{"message":"Not Found"}"#, ""),
    );
    assert_eq!(run(&fakes).unwrap().latest_release, "none");
}

#[test]
fn an_exhausted_allowance_gives_the_rate_limit_sentence() {
    let fakes = fake(
        (
            403,
            r#"{"message":"API rate limit exceeded"}"#,
            "x-ratelimit-remaining: 0\\r\\n",
        ),
        (200, RELEASE_JSON, ""),
    );
    assert_eq!(
        run(&fakes).unwrap_err(),
        "GitHub's rate limit for unauthenticated requests is used up; try again in an hour"
    );
}

#[test]
fn another_403_is_a_one_line_status_not_a_rate_limit() {
    let fakes = fake(
        (
            403,
            r#"{"message":"Forbidden"}"#,
            "x-ratelimit-remaining: 41\\r\\n",
        ),
        (200, RELEASE_JSON, ""),
    );
    let err = run(&fakes).unwrap_err();
    assert!(err.contains("403"), "{err}");
    assert!(!err.contains("rate limit"), "{err}");
}

#[test]
fn garbage_in_a_200_is_reported_not_trusted() {
    let fakes = fake((200, "<html>", ""), (200, RELEASE_JSON, ""));
    assert!(run(&fakes).unwrap_err().contains("not what was expected"));
}

#[test]
fn a_hostile_repository_name_never_reaches_curl() {
    let fakes = fake((200, REPO_JSON, ""), (200, RELEASE_JSON, ""));
    let work = TestDir::new("slim-tools");
    for bad in ["", "a/b", "a b", "a?x=1", "../x"] {
        let result = fetch_snapshot(&ctx(&fakes), work.path(), "p", "o", bad, "2026-10-09");
        assert!(result.is_err(), "{bad}");
    }
}

#[test]
fn the_request_is_unauthenticated_and_bounded() {
    let work = TestDir::new("slim-tools");
    let inv = super::tools::curl_api_get(&super::tools::CurlApiGet {
        url: "https://api.github.com/repos/a/b",
        body: &work.path().join("b"),
        headers: &work.path().join("h"),
        max_bytes: MAX_RESPONSE_BYTES,
    })
    .unwrap();
    let argv = inv.argv().join(" ");
    assert!(argv.contains("--max-filesize 1048576"), "{argv}");
    assert!(argv.contains("--proto =https"), "{argv}");
    assert!(
        argv.contains("Accept: application/vnd.github+json"),
        "{argv}"
    );
    assert!(!argv.to_lowercase().contains("authorization"), "{argv}");
}

#[test]
fn a_refresh_is_allowed_once_a_day() {
    let now = Instant::now();
    assert!(refresh_allowed(None, now));
    assert!(!refresh_allowed(Some(now), now));
    if let Some(an_hour_ago) = now.checked_sub(Duration::from_secs(3600)) {
        assert!(!refresh_allowed(Some(an_hour_ago), now));
    }
    if let Some(just_over) = now.checked_sub(REFRESH_INTERVAL + Duration::from_secs(1)) {
        assert!(refresh_allowed(Some(just_over), now));
    }
}
