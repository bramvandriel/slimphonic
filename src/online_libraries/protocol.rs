//! What the app and its web child say to each other: one JSON object per line, both ways.
//! The child is our own binary, but what it reports comes from web pages, so every line is
//! read with a length limit and an unreadable line is skipped, never trusted.

use std::io::BufRead;

use serde::{Deserialize, Serialize};

use super::recipe::SignInState;

/// Longest line either side sends or reads.
pub(crate) const MAX_LINE_BYTES: usize = 64 * 1024;
/// A page's URL and title are cut to this before they are sent, so a legitimate event
/// stays far below `MAX_LINE_BYTES` whatever the page holds (a `data:` URL, a huge title).
pub(crate) const MAX_PAGE_TEXT_BYTES: usize = 2048;

/// App to child.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Command {
    /// Dock into `parent`, the native window to dock into (an X11 window id on Linux).
    Embed {
        parent: u64,
    },
    /// Show this site's tab, loading its home page the first time.
    Show(String),
    /// The content area's size in physical pixels.
    Size([u32; 2]),
    /// The page is on show, or hidden with its window or behind the Settings tab.
    Visible(bool),
    Back,
    Forward,
    Reload,
    Home,
    /// Where the next downloads go: this folder ("for the project"), or `None` for each
    /// service's own folder under the download root.
    DownloadInto(Option<std::path::PathBuf>),
    Quit,
}

/// Child to app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Event {
    /// Started; the web engine's name and version as the child reports it, for the Info tab.
    Ready { engine: String },
    /// A tab's page changed or settled.
    Page(Page),
    DownloadStarted {
        site: String,
        name: String,
        /// The address asked for, empty when too long to carry.
        url: String,
    },
    /// A running download's progress, sent when a whole percent or (size unknown) 64 KiB
    /// more arrived: the bytes so far and the response's length, `None` when it has none.
    DownloadProgress {
        site: String,
        name: String,
        received: u64,
        total: Option<u64>,
    },
    /// A finished file, already in its site's folder under its final name (`path`); `name` is
    /// the one the download was announced under, which a numbered file name no longer is.
    Downloaded {
        site: String,
        name: String,
        path: String,
    },
    DownloadFailed {
        site: String,
        name: String,
        error: String,
    },
    /// How many downloads are running; the window is not destroyed while any are.
    DownloadsActive(u32),
    /// The site's page no longer shows what its recipe expects.
    RecipeMismatch {
        site: String,
        url: String,
        missing: Vec<String>,
    },
    /// The web process of a tab died (WebKit's `web-process-terminated`).
    PageCrashed { site: String, reason: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Page {
    pub site: String,
    pub url: String,
    pub title: String,
    /// `None` where the state is not judged (a login or provider page).
    pub signed_in: Option<SignInState>,
    pub compact: bool,
    pub can_back: bool,
    pub can_forward: bool,
}

/// One line read with `read_line_bounded`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Line {
    Text(String),
    /// Longer than `MAX_LINE_BYTES`: the rest of it was read and dropped.
    TooLong,
    /// Not UTF-8.
    NotText,
    Eof,
}

/// Reads one line of at most `MAX_LINE_BYTES`, never more into memory: an over-long line is
/// drained to its end and reported as `TooLong`, so the next read starts on a fresh line.
pub(crate) fn read_line_bounded(reader: &mut impl BufRead) -> std::io::Result<Line> {
    let mut buf = Vec::new();
    let mut too_long = false;
    loop {
        let available = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if available.is_empty() {
            return Ok(if too_long {
                Line::TooLong
            } else if buf.is_empty() {
                Line::Eof
            } else {
                finish(buf)
            });
        }
        let (chunk, found_end) = match available.iter().position(|&b| b == b'\n') {
            Some(i) => (&available[..i], Some(i + 1)),
            None => (available, None),
        };
        if !too_long {
            if buf.len() + chunk.len() > MAX_LINE_BYTES {
                too_long = true;
                buf = Vec::new();
            } else {
                buf.extend_from_slice(chunk);
            }
        }
        let used = found_end.unwrap_or(available.len());
        reader.consume(used);
        if found_end.is_some() {
            return Ok(if too_long { Line::TooLong } else { finish(buf) });
        }
    }
}

fn finish(mut buf: Vec<u8>) -> Line {
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8(buf).map_or(Line::NotText, Line::Text)
}

/// A line as an event, or `None` for anything else (the test harness prints to stdout too,
/// and a broken child may print anything).
pub(crate) fn parse_event(line: &str) -> Option<Event> {
    let line = line.trim();
    line.starts_with('{')
        .then(|| serde_json::from_str(line).ok())
        .flatten()
}

/// A line as a command, or `None`.
pub(crate) fn parse_command(line: &str) -> Option<Command> {
    serde_json::from_str(line.trim()).ok()
}

/// One message as its line, newline included.
pub(crate) fn to_line<T: Serialize>(message: &T) -> String {
    let mut line = serde_json::to_string(message).expect("protocol types always serialize");
    line.push('\n');
    line
}

/// `text` cut to at most `max` bytes on a character boundary.
pub(crate) fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}
