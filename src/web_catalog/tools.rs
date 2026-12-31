//! The one place that spawns external programs (`curl`, `tar`, `unzip`, `ar`, `7z`). Nothing
//! else in `src/` names `Command` (a test greps for it), so every argument, every byte of
//! captured output and every wait is bounded here once:
//!
//! - arguments are arrays, never a shell string, and a member name from an archive can never
//!   become an option (`check_member_name`);
//! - stdin is `/dev/null`, stdout and stderr are drained on their own threads into capped
//!   buffers (the tail is kept), and a child that outlives its timeout or a cancel is killed
//!   and reaped, never left a zombie;
//! - the child gets a clean environment (`PATH`, `HOME`, `LC_ALL=C.UTF-8` so output parses and non-ASCII member
//!   names come out whole, and the proxy and CA variables curl needs) instead of ours.
//!
//! The listing parsers are pure functions on the captured stdout, so the archive code above
//! this never sees a tool's raw text.
//!
//! A second contract, `spawn_long_lived`, is for a child that lives beside the app (the
//! Online libraries' web child): stdin, stdout and stderr piped to the caller, no timeout,
//! killed and reaped when its `LongLivedChild` is dropped, and an environment cleared then
//! given only what a desktop program needs (`long_lived_env`: the display, the session bus,
//! the user's language and input method, WebKit's own switches; not `LC_ALL`).
//!
//! A third, `spawn_plugin_host`, starts the sandbox's plugin host child (our own binary, a
//! socket as its fd 0, the shared memory sent over it, the environment inherited).
//!
//! A fourth, `show_folder`, hands a folder to the system's file manager and does not wait.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::platform::os::Os;
use crate::platform::process::tool_text;

/// Entries past this are ignored by every listing parser; callers refuse such archives.
/// Real releases are big: Cardinal 26.02 lists 57 220 members, DPF-Plugins 1.7 lists 17 193,
/// so the cap sits well above them while still refusing a bomb.
pub(crate) const MAX_LIST_ENTRIES: usize = 100_000;
/// Default capture cap for stdout and stderr: enough to explain a failure, no more.
const CAPTURE_CAP: usize = 8 * 1024;
/// A 10 000-entry listing at the longest plausible line length fits here.
const LIST_CAPTURE_CAP: usize = 32 * 1024 * 1024;
const MAX_MEMBER_NAME: usize = 4096;
const POLL: Duration = Duration::from_millis(10);
const STDERR_TAIL_CHARS: usize = 400;
const LIST_TIMEOUT: Duration = Duration::from_secs(120);
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(600);
/// curl has no `--max-time` (a slow link must not be cut off); its own stall detection and the
/// caller's cancel end a bad transfer. This is only the backstop against a hung process.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(6 * 3600);
/// The backstop for a JSON GET (curl's own `--max-time` is 30 s).
const API_TIMEOUT: Duration = Duration::from_secs(45);
/// Environment a child may inherit besides `PATH`/`HOME`: curl's proxy and trust-store knobs,
/// and the variable Windows needs to resolve a host name (unset elsewhere).
const PASSED_ENV: [&str; 12] = [
    "SystemRoot",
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Tool {
    Curl,
    Tar,
    Unzip,
    Ar,
    SevenZ,
    /// PolicyKit's one-shot root runner, for the DAW priority raise. Not in `ALL`.
    Pkexec,
    /// This executable, re-run as the plugin probe child. Not in `ALL`: it is always present.
    SelfExe,
    /// The desktop's opener, which shows a folder in the file manager. Not in `ALL`.
    FileManager,
}

impl Tool {
    pub(crate) const ALL: [Tool; 5] = [Tool::Curl, Tool::Tar, Tool::Unzip, Tool::Ar, Tool::SevenZ];

    pub(crate) fn program(self) -> &'static str {
        match self {
            Tool::Curl => "curl",
            Tool::Tar => "tar",
            Tool::Unzip => "unzip",
            Tool::Ar => "ar",
            Tool::SevenZ => "7z",
            Tool::Pkexec => "pkexec",
            Tool::SelfExe => "slimphonic",
            Tool::FileManager => file_manager_program(Os::CURRENT),
        }
    }
}

/// The program that opens a folder in the user's file manager. Not egui's `open_url`: its
/// `webbrowser` hands a `file://` folder to the web browser, not the file manager.
pub(crate) fn file_manager_program(os: Os) -> &'static str {
    match os {
        Os::Linux => "xdg-open",
        Os::MacOs => "open",
        Os::Windows => "explorer",
    }
}

impl fmt::Display for Tool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.program())
    }
}

/// Finds `tool` on the search path (no shell).
pub(crate) fn which(tool: Tool) -> Option<PathBuf> {
    which_in(tool, &search_path())
}

/// `$PATH`, on Windows behind the system's own folder: a Git Bash `tar` found first cannot
/// read a ZIP.
pub(crate) fn search_path() -> OsString {
    let path = std::env::var_os("PATH").unwrap_or_default();
    match std::env::var_os("SystemRoot").filter(|_| cfg!(windows)) {
        Some(root) => {
            let system = Path::new(&root).join("System32");
            let dirs = std::iter::once(system).chain(std::env::split_paths(&path));
            std::env::join_paths(dirs).unwrap_or(path)
        }
        None => path,
    }
}

fn which_in(tool: Tool, path: &OsStr) -> Option<PathBuf> {
    let names = candidate_names(Os::CURRENT, tool.program());
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| crate::platform::fs::is_executable(candidate))
}

/// The file names a program may go by in a `PATH` folder, best first. Windows lists the
/// common `PATHEXT` entries rather than reading the environment.
pub(crate) fn candidate_names(os: Os, program: &str) -> Vec<String> {
    match os {
        Os::Linux | Os::MacOs => vec![program.to_string()],
        Os::Windows => ["exe", "cmd", "bat"]
            .iter()
            .map(|ext| format!("{program}.{ext}"))
            .collect(),
    }
}

/// Which of the tools are installed, so the UI can say "needs the 7z tool".
#[derive(Debug, Clone, Default)]
pub(crate) struct ToolSet {
    present: Vec<(Tool, PathBuf)>,
}

impl ToolSet {
    pub(crate) fn has(&self, tool: Tool) -> bool {
        self.present.iter().any(|(t, _)| *t == tool)
    }

    pub(crate) fn missing(&self) -> Vec<Tool> {
        Tool::ALL.into_iter().filter(|t| !self.has(*t)).collect()
    }
}

pub(crate) fn available() -> ToolSet {
    ToolSet {
        present: Tool::ALL
            .into_iter()
            .filter_map(|t| which(t).map(|p| (t, p)))
            .collect(),
    }
}

/// One program run, fully described before anything spawns, so a test can assert the exact
/// argv a builder produced.
#[derive(Debug, Clone)]
pub(crate) struct Invocation {
    pub tool: Tool,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub timeout: Duration,
    pub cancel: Option<Arc<AtomicBool>>,
    /// Replaces `$PATH` for both the program lookup and the child (tests put fake tools here).
    pub path: Option<OsString>,
    pub stdout_cap: usize,
    pub stderr_cap: usize,
    /// An explicit program instead of a `$PATH` lookup of `tool`.
    pub program: Option<PathBuf>,
    /// Extra variables on top of the clean environment (the probe's one variable).
    pub env: Vec<(OsString, OsString)>,
}

impl Invocation {
    pub(crate) fn new<I, S>(tool: Tool, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        Invocation {
            tool,
            args: args.into_iter().map(Into::into).collect(),
            cwd: None,
            timeout: EXTRACT_TIMEOUT,
            cancel: None,
            path: None,
            stdout_cap: CAPTURE_CAP,
            stderr_cap: CAPTURE_CAP,
            program: None,
            env: Vec::new(),
        }
    }

    /// Runs `program` itself (this executable, for the plugin probe).
    pub(crate) fn for_program<I, S>(program: PathBuf, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        let mut inv = Invocation::new(Tool::SelfExe, args);
        inv.program = Some(program);
        inv
    }

    /// `pkexec /bin/sh -c <script>`: the script is a fixed string from the caller, never a
    /// file. The password dialog belongs to the user's session, so the variables that find it
    /// pass through; the wait is long because a person answers.
    pub(crate) fn pkexec_sh(script: &str) -> Self {
        let mut inv = Invocation::new(Tool::Pkexec, ["/bin/sh", "-c", script])
            .with_timeout(Duration::from_secs(300));
        for name in [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XAUTHORITY",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
        ] {
            if let Some(value) = std::env::var_os(name) {
                inv = inv.env(name, value);
            }
        }
        inv
    }

    pub(crate) fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    pub(crate) fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_cancel(mut self, cancel: Arc<AtomicBool>) -> Self {
        self.cancel = Some(cancel);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_path(mut self, path: impl Into<OsString>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// The arguments as lossy strings, for assertions and logs.
    #[cfg(test)]
    pub(crate) fn argv(&self) -> Vec<String> {
        self.args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }
}

#[derive(Debug)]
pub(crate) struct Output {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
    /// The tool wrote more than `stdout_cap`; `stdout` is only its tail.
    pub stdout_truncated: bool,
}

#[derive(Debug)]
pub(crate) enum ToolError {
    NotFound(Tool),
    Timeout(Tool),
    Cancelled,
    /// `code` is `None` when a signal ended the tool.
    Failed {
        tool: Tool,
        code: Option<i32>,
        stderr_tail: String,
    },
    /// A builder refused an argument (a hostile member name, a non-https URL).
    BadArgument(String),
    Io(String),
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToolError::NotFound(tool) => write!(f, "needs the {tool} tool, which is not installed"),
            ToolError::Timeout(tool) => write!(f, "{tool} took too long and was stopped"),
            ToolError::Cancelled => f.write_str("cancelled"),
            ToolError::BadArgument(why) => write!(f, "refused an unsafe argument: {why}"),
            ToolError::Io(why) => write!(f, "could not run the tool: {why}"),
            ToolError::Failed {
                tool: Tool::Curl,
                code: Some(code),
                stderr_tail,
            } => {
                let what = match code {
                    6 => "could not look up the download server",
                    7 => "could not connect to the download server",
                    18 => "the download ended early",
                    22 => "the server refused the download",
                    28 => "the download stalled",
                    35 | 51 | 58 | 59 | 60 | 77 | 83 => "the secure connection failed",
                    63 => "the file is larger than expected",
                    _ => "the download failed",
                };
                write!(f, "{what} (curl exit {code}){}", detail(stderr_tail))
            }
            ToolError::Failed {
                tool,
                code,
                stderr_tail,
            } => match code {
                Some(code) => write!(f, "{tool} failed (exit {code}){}", detail(stderr_tail)),
                None => write!(f, "{tool} was killed by a signal{}", detail(stderr_tail)),
            },
        }
    }
}

fn detail(stderr_tail: &str) -> String {
    if stderr_tail.is_empty() {
        String::new()
    } else {
        format!(": {stderr_tail}")
    }
}

impl std::error::Error for ToolError {}

/// The exit-code matrix, written once. `tar`, `ar`, `7z` and `curl` must exit 0. `unzip` also
/// exits 1 for "a warning, but it finished"; that is accepted only when every stderr line is
/// the warning we expect (a stripped absolute path or `..`), because the same code covers
/// skipped members too.
pub(crate) fn accepts(tool: Tool, code: Option<i32>, stderr: &str) -> bool {
    match (tool, code) {
        (_, Some(0)) => true,
        (Tool::Unzip, Some(1)) => stderr.lines().all(|l| {
            let l = l.trim();
            l.is_empty() || (l.starts_with("warning:") && l.contains("stripped"))
        }),
        _ => false,
    }
}

/// Runs `invocation` and applies the exit-code matrix.
pub(crate) fn run(invocation: Invocation) -> Result<Output, ToolError> {
    let tool = invocation.tool;
    let out = run_raw(invocation)?;
    if accepts(tool, out.status.code(), &out.stderr) {
        Ok(out)
    } else {
        Err(ToolError::Failed {
            tool,
            code: out.status.code(),
            stderr_tail: tail_chars(&out.stderr, STDERR_TAIL_CHARS),
        })
    }
}

/// Runs `script` as root through `pkexec` and returns its exit code (126 and 127 mean the
/// password dialog was dismissed or refused; `None` is a signal).
pub(crate) fn run_pkexec_script(script: &str) -> Result<Option<i32>, ToolError> {
    run_raw(Invocation::pkexec_sh(script)).map(|out| out.status.code())
}

fn tail_chars(text: &str, n: usize) -> String {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(n);
    text.chars()
        .skip(skip)
        .collect::<String>()
        .replace('\n', " ")
}

/// Kills and reaps the child on every exit path, including a panic.
struct ChildGuard {
    child: Child,
    reaped: bool,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

struct Captured {
    bytes: Vec<u8>,
    truncated: bool,
}

/// Drains `reader` to the end, keeping only the last `cap` bytes.
fn spawn_drain<R: Read + Send + 'static>(mut reader: R, cap: usize) -> JoinHandle<Captured> {
    // no settings on this thread: drains a child's pipe
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut truncated = false;
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    bytes.extend_from_slice(&chunk[..n]);
                    // Trim in batches so a flood costs one memmove per `cap` bytes, not per read.
                    if bytes.len() > cap.saturating_mul(2) {
                        bytes.drain(..bytes.len() - cap);
                        truncated = true;
                    }
                }
            }
        }
        if bytes.len() > cap {
            bytes.drain(..bytes.len() - cap);
            truncated = true;
        }
        Captured { bytes, truncated }
    })
}

/// `run` without the exit-code check: the caller reads the status itself.
pub(crate) fn run_raw(inv: Invocation) -> Result<Output, ToolError> {
    let tool = inv.tool;
    let path = match &inv.path {
        Some(p) => p.clone(),
        None => search_path(),
    };
    let program = match &inv.program {
        Some(p) => p.clone(),
        None => which_in(tool, &path).ok_or(ToolError::NotFound(tool))?,
    };

    let mut cmd = Command::new(program);
    cmd.args(&inv.args)
        .env_clear()
        .env("PATH", &path)
        .env("LC_ALL", "C.UTF-8")
        .env("LANG", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(home) = std::env::var_os("HOME") {
        cmd.env("HOME", home);
    }
    for name in PASSED_ENV {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    for (key, value) in &inv.env {
        cmd.env(key, value);
    }
    if let Some(cwd) = &inv.cwd {
        cmd.current_dir(cwd);
    }

    let child = spawn_retrying(&mut cmd)?;
    let mut guard = ChildGuard {
        child,
        reaped: false,
    };
    let stdout = guard
        .child
        .stdout
        .take()
        .map(|s| spawn_drain(s, inv.stdout_cap));
    let stderr = guard
        .child
        .stderr
        .take()
        .map(|s| spawn_drain(s, inv.stderr_cap));

    let deadline = Instant::now() + inv.timeout;
    let status = loop {
        match guard.child.try_wait() {
            Ok(Some(status)) => {
                guard.reaped = true;
                break status;
            }
            Ok(None) => {}
            Err(e) => return Err(ToolError::Io(e.to_string())),
        }
        let cancelled = inv
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed));
        if cancelled || Instant::now() >= deadline {
            let _ = guard.child.kill();
            let _ = guard.child.wait();
            guard.reaped = true;
            // The drain threads are left to finish on their own: a grandchild that inherited
            // the pipes would otherwise make us wait for it.
            return Err(if cancelled {
                ToolError::Cancelled
            } else {
                ToolError::Timeout(tool)
            });
        }
        std::thread::sleep(POLL);
    };

    let join = |h: Option<JoinHandle<Captured>>| {
        h.and_then(|h| h.join().ok()).unwrap_or(Captured {
            bytes: Vec::new(),
            truncated: false,
        })
    };
    let out = join(stdout);
    let err = join(stderr);
    Ok(Output {
        status,
        stdout: tool_text(&out.bytes),
        stderr: tool_text(&err.bytes),
        stdout_truncated: out.truncated,
    })
}

/// Spawning a just-written script can fail with ETXTBSY while another thread's fork still
/// holds the write fd; it clears within milliseconds.
fn spawn_retrying(cmd: &mut Command) -> Result<Child, ToolError> {
    let mut attempts = 0;
    loop {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(e) if e.raw_os_error() == Some(26) && attempts < 20 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(ToolError::Io(e.to_string())),
        }
    }
}

// ---- argument validation --------------------------------------------------------------

/// The one check every archive member name passes before it reaches a tool. A name must be a
/// plain relative path: it cannot start with `-` or `@` (an option, a 7z list file), contain
/// `..`, control characters or backslashes, or hold the wildcard characters `* ? [` that
/// `unzip` and `7z` would expand into other members.
pub(crate) fn check_member_name(name: &str) -> Result<(), ToolError> {
    let bad = |why: &str| Err(ToolError::BadArgument(format!("member {name:?}: {why}")));
    if name.is_empty() || name.len() > MAX_MEMBER_NAME {
        return bad("empty or too long");
    }
    if name.starts_with('/') {
        return bad("absolute path");
    }
    if name.starts_with('-') || name.starts_with('@') {
        return bad("would read as an option");
    }
    if name.chars().any(|c| c.is_control() || c == '\\') {
        return bad("control character or backslash");
    }
    if name.chars().any(|c| matches!(c, '*' | '?' | '[')) {
        return bad("wildcard character");
    }
    if name.split('/').any(|part| part == "..") {
        return bad("parent directory");
    }
    Ok(())
}

fn check_members(files: &[String], dirs: &[String]) -> Result<(), ToolError> {
    if files.is_empty() && dirs.is_empty() {
        return Err(ToolError::BadArgument("no members to extract".into()));
    }
    files
        .iter()
        .chain(dirs)
        .try_for_each(|m| check_member_name(m))
}

/// A path as one argument that cannot be read as an option.
fn path_arg(path: &Path) -> OsString {
    if path.is_absolute() || !path.as_os_str().as_encoded_bytes().starts_with(b"-") {
        path.as_os_str().to_owned()
    } else {
        Path::new(".").join(path).into_os_string()
    }
}

// ---- invocation builders --------------------------------------------------------------

pub(crate) struct CurlDownload<'a> {
    pub url: &'a str,
    pub dest: &'a Path,
    pub max_bytes: u64,
    pub resume: bool,
}

/// A download. stdout carries `-w`'s `<http code> <effective url>`, which the caller re-checks
/// against the host allow-list. No `--max-time`: a stall (under 1 KB/s for 60 s) ends it, not
/// a slow link.
pub(crate) fn curl_download(req: &CurlDownload) -> Result<Invocation, ToolError> {
    if !req.url.starts_with("https://") || req.url.chars().any(|c| c.is_control() || c == ' ') {
        return Err(ToolError::BadArgument(format!(
            "not an https URL: {:?}",
            req.url
        )));
    }
    let mut args: Vec<OsString> = [
        "-fsSL",
        // An address is one file, whatever brackets it holds.
        "--globoff",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        // GitHub and u-he redirect twice; a chain longer than this is refused outright, and
        // where it ends is checked against the entry's hosts (`download::redirect_problem`).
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
    ]
    .map(OsString::from)
    .into();
    if req.resume {
        args.extend(["-C", "-"].map(OsString::from));
    }
    args.extend(["--max-filesize".into(), req.max_bytes.to_string().into()]);
    args.extend([
        "-A".into(),
        concat!("Slimphonic/", env!("CARGO_PKG_VERSION")).into(),
    ]);
    args.extend(["-w".into(), "%{http_code} %{url_effective}".into()]);
    args.extend(["-o".into(), path_arg(req.dest)]);
    args.push(req.url.into());
    Ok(Invocation::new(Tool::Curl, args).with_timeout(DOWNLOAD_TIMEOUT))
}

pub(crate) struct CurlApiGet<'a> {
    pub url: &'a str,
    /// The body, written even for an error status (the API explains a refusal there).
    pub body: &'a Path,
    /// The response headers, to read the rate-limit counters from.
    pub headers: &'a Path,
    pub max_bytes: u64,
}

/// One small JSON GET. No `-f`: a 403 must still deliver its body and headers, so the caller
/// reads the status from stdout (`-w '%{http_code}'`). Unlike a download it has a wall-clock
/// limit, since a reply this small should never take long.
pub(crate) fn curl_api_get(req: &CurlApiGet) -> Result<Invocation, ToolError> {
    if !req.url.starts_with("https://") || req.url.chars().any(|c| c.is_control() || c == ' ') {
        return Err(ToolError::BadArgument(format!(
            "not an https URL: {:?}",
            req.url
        )));
    }
    let mut args: Vec<OsString> = [
        "-sS",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--tlsv1.2",
        "--connect-timeout",
        "15",
        "--max-time",
        "30",
        "-H",
        "Accept: application/vnd.github+json",
    ]
    .map(OsString::from)
    .into();
    args.extend(["--max-filesize".into(), req.max_bytes.to_string().into()]);
    args.extend([
        "-A".into(),
        concat!("Slimphonic/", env!("CARGO_PKG_VERSION")).into(),
    ]);
    args.extend(["-w".into(), "%{http_code}".into()]);
    args.extend(["-D".into(), path_arg(req.headers)]);
    args.extend(["-o".into(), path_arg(req.body)]);
    args.push(req.url.into());
    Ok(Invocation::new(Tool::Curl, args).with_timeout(API_TIMEOUT))
}

fn listing(tool: Tool, args: Vec<OsString>) -> Invocation {
    let mut inv = Invocation::new(tool, args).with_timeout(LIST_TIMEOUT);
    inv.stdout_cap = LIST_CAPTURE_CAP;
    inv
}

/// Gzip and xz are detected by tar itself from the content.
pub(crate) fn tar_list(archive: &Path) -> Invocation {
    listing(Tool::Tar, vec!["-tvf".into(), path_arg(archive)])
}

/// `files` are regular-file members; `dirs` are bundle directories, extracted whole by naming the
/// directory alone (tar and 7z recurse into a named directory), so the names inside never reach
/// the command line.
pub(crate) fn tar_extract(
    archive: &Path,
    files: &[String],
    dirs: &[String],
    dest: &Path,
) -> Result<Invocation, ToolError> {
    check_members(files, dirs)?;
    let mut args: Vec<OsString> = vec!["-xf".into(), path_arg(archive), "-C".into(), dest.into()];
    args.extend(["--no-same-owner", "--no-same-permissions", "--"].map(OsString::from));
    args.extend(files.iter().chain(dirs).map(OsString::from));
    Ok(Invocation::new(Tool::Tar, args))
}

/// `unzip -Z` (zipinfo's short listing) rather than `-l` or `-Z1`: it is the only one that
/// shows the permission string, so a symlink entry is recognisable, and it still has the size.
pub(crate) fn unzip_list(archive: &Path) -> Invocation {
    listing(Tool::Unzip, vec!["-Z".into(), path_arg(archive)])
}

/// A directory is extracted as `dir/*`: the wildcard is this builder's own, the name itself
/// has passed `check_member_name`.
pub(crate) fn unzip_extract(
    archive: &Path,
    files: &[String],
    dirs: &[String],
    dest: &Path,
) -> Result<Invocation, ToolError> {
    check_members(files, dirs)?;
    let mut args: Vec<OsString> = vec!["-o".into(), "-qq".into(), path_arg(archive)];
    args.extend(files.iter().map(OsString::from));
    args.extend(dirs.iter().map(|d| OsString::from(format!("{d}/*"))));
    args.extend(["-d".into(), dest.into()]);
    Ok(Invocation::new(Tool::Unzip, args))
}

pub(crate) fn ar_list(deb: &Path) -> Invocation {
    listing(Tool::Ar, vec!["t".into(), path_arg(deb)])
}

/// `ar x` has no destination option, so it runs with `cwd = dest`; the archive path is made
/// absolute for that reason.
pub(crate) fn ar_extract(deb: &Path, member: &str, dest: &Path) -> Result<Invocation, ToolError> {
    check_member_name(member)?;
    let deb = std::path::absolute(deb).map_err(|e| ToolError::Io(e.to_string()))?;
    let mut inv = Invocation::new(
        Tool::Ar,
        vec!["x".into(), deb.into_os_string(), member.into()],
    );
    inv.cwd = Some(dest.to_path_buf());
    Ok(inv)
}

pub(crate) fn sevenz_list(archive: &Path) -> Invocation {
    listing(
        Tool::SevenZ,
        vec!["l".into(), "-slt".into(), path_arg(archive)],
    )
}

pub(crate) fn sevenz_extract(
    archive: &Path,
    files: &[String],
    dirs: &[String],
    dest: &Path,
) -> Result<Invocation, ToolError> {
    check_members(files, dirs)?;
    let mut out_dir = OsString::from("-o");
    out_dir.push(dest);
    let mut args: Vec<OsString> = vec!["x".into(), "-y".into(), out_dir, path_arg(archive)];
    args.extend(files.iter().chain(dirs).map(OsString::from));
    Ok(Invocation::new(Tool::SevenZ, args))
}

/// Every member of a tarball into `dest` (a sound pack, whose listing was checked whole):
/// no member names reach the command line, so none can be read as a wildcard or option.
pub(crate) fn tar_extract_all(archive: &Path, dest: &Path) -> Invocation {
    let mut args: Vec<OsString> = vec!["-xf".into(), path_arg(archive), "-C".into(), dest.into()];
    args.extend(["--no-same-owner", "--no-same-permissions"].map(OsString::from));
    Invocation::new(Tool::Tar, args)
}

/// `tar_extract_all` for a zip.
pub(crate) fn unzip_extract_all(archive: &Path, dest: &Path) -> Invocation {
    let args: Vec<OsString> = vec![
        "-o".into(),
        "-qq".into(),
        path_arg(archive),
        "-d".into(),
        dest.into(),
    ];
    Invocation::new(Tool::Unzip, args)
}

/// `tar_extract_all` for a 7z.
pub(crate) fn sevenz_extract_all(archive: &Path, dest: &Path) -> Invocation {
    let mut out_dir = OsString::from("-o");
    out_dir.push(dest);
    let args: Vec<OsString> = vec!["x".into(), "-y".into(), out_dir, path_arg(archive)];
    Invocation::new(Tool::SevenZ, args)
}

// ---- listing parsers ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemberKind {
    File,
    Dir,
    Symlink,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Member {
    pub path: String,
    /// Declared uncompressed size; 0 when the listing has none (`ar t`).
    pub size: u64,
    pub kind: MemberKind,
}

/// The first `n` whitespace-separated tokens of `line` and the untouched rest after them
/// (names keep their inner spaces).
fn split_fields(line: &str, n: usize) -> Option<(Vec<&str>, &str)> {
    let mut fields = Vec::with_capacity(n);
    let mut rest = line.trim_start();
    for _ in 0..n {
        let end = rest.find(char::is_whitespace)?;
        fields.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    (!rest.is_empty()).then_some((fields, rest))
}

/// An `ls -l` style mode string: a type character then nine permission characters.
fn is_mode(token: &str) -> bool {
    token.len() >= 10
        && token.is_ascii()
        && token[1..10].chars().all(|c| "rwxstST-".contains(c))
        && "-dlhcbps".contains(&token[..1])
}

/// zipinfo's host field for the archivers whose entries carry DOS attributes, not a Unix mode.
const DOS_HOSTS: [&str; 2] = ["fat", "ntf"];

/// zipinfo's DOS attributes: `-` or `d`, then six of `rwxahs-`.
fn is_dos_mode(token: &str) -> bool {
    token.len() == 7
        && token.is_ascii()
        && "-d".contains(&token[..1])
        && token[1..].chars().all(|c| "rwxahs-".contains(c))
}

fn kind_of_mode(mode: &str) -> MemberKind {
    match mode.as_bytes()[0] {
        b'-' => MemberKind::File,
        b'd' => MemberKind::Dir,
        b'l' => MemberKind::Symlink,
        _ => MemberKind::Other,
    }
}

fn trimmed_dir(path: &str, kind: MemberKind) -> String {
    match kind {
        MemberKind::Dir => path.trim_end_matches('/').to_string(),
        _ => path.to_string(),
    }
}

/// `tar -tvf`, GNU (`mode owner/group size date time name`) or bsdtar (`mode links owner group
/// size month day time name`). A symlink's ` -> target` and a hard link's ` link to target`
/// are dropped: only the member's own name is kept.
pub(crate) fn parse_tar_list(text: &str) -> Vec<Member> {
    let mut members = Vec::new();
    for line in text.lines() {
        if members.len() >= MAX_LIST_ENTRIES {
            break;
        }
        let mut tokens = line.split_whitespace();
        let Some(first) = tokens.next().filter(|t| is_mode(t)) else {
            continue;
        };
        let (size_at, skip) = if tokens.next().is_some_and(|t| t.contains('/')) {
            (2, 5)
        } else {
            (4, 8)
        };
        let Some((fields, rest)) = split_fields(line, skip) else {
            continue;
        };
        let Ok(size) = fields[size_at].parse::<u64>() else {
            continue;
        };
        let kind = kind_of_mode(first);
        let name = match kind {
            MemberKind::Symlink => rest.split(" -> ").next().unwrap_or(rest),
            MemberKind::Other => rest.split(" link to ").next().unwrap_or(rest),
            _ => rest,
        };
        members.push(Member {
            path: trimmed_dir(name, kind),
            size,
            kind,
        });
    }
    members
}

/// `unzip -Z`: `perms version os size flags method date time name`. Header and footer lines
/// do not start with a mode string and are skipped.
pub(crate) fn parse_unzip_list(text: &str) -> Vec<Member> {
    let mut members = Vec::new();
    for line in text.lines() {
        if members.len() >= MAX_LIST_ENTRIES {
            break;
        }
        // zipinfo prints `?` for the type of an entry whose archiver stored no Unix file type
        // (Wolf Shaper's release zip): such an entry can't be a link or device, unzip writes
        // it as a plain file, or a directory when its name ends in `/`.
        // A zip made on Windows (MT Power DrumKit's) lists DOS attributes instead of a Unix mode
        // (`-rw----`, `drwx---`) with the host `fat` or `ntf`: those file systems have no
        // links or devices, so the entry is a file, or a directory by its `d`.
        let mut tokens = line.split_whitespace();
        let Some(first) = tokens.next().filter(|t| {
            is_mode(t)
                || is_mode(&t.replacen('?', "-", 1))
                || (is_dos_mode(t) && tokens.nth(1).is_some_and(|host| DOS_HOSTS.contains(&host)))
        }) else {
            continue;
        };
        let Some((fields, rest)) = split_fields(line, 8) else {
            continue;
        };
        let Ok(size) = fields[3].parse::<u64>() else {
            continue;
        };
        let kind = match first.as_bytes()[0] {
            b'?' if rest.ends_with('/') => MemberKind::Dir,
            b'?' => MemberKind::File,
            _ if is_dos_mode(first) => match first.as_bytes()[0] {
                b'd' => MemberKind::Dir,
                _ => MemberKind::File,
            },
            _ => kind_of_mode(first),
        };
        members.push(Member {
            path: trimmed_dir(rest, kind),
            size,
            kind,
        });
    }
    members
}

/// `ar t`: one member name per line. The listing has no sizes (0) or types (`File`).
pub(crate) fn parse_ar_list(text: &str) -> Vec<Member> {
    text.lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty())
        .take(MAX_LIST_ENTRIES)
        .map(|l| Member {
            path: l.to_string(),
            size: 0,
            kind: MemberKind::File,
        })
        .collect()
}

#[derive(Default)]
struct SevenZBlock {
    path: Option<String>,
    size: u64,
    attributes: String,
    folder: bool,
}

impl SevenZBlock {
    fn into_member(self) -> Option<Member> {
        let mut kind = MemberKind::File;
        for token in self.attributes.split_whitespace() {
            if is_mode(token) {
                kind = kind_of_mode(token);
            } else if token.starts_with('D') && kind == MemberKind::File {
                kind = MemberKind::Dir;
            }
        }
        if self.folder {
            kind = MemberKind::Dir;
        }
        let path = trimmed_dir(&self.path?, kind);
        Some(Member {
            path,
            size: self.size,
            kind,
        })
    }
}

/// `7z l -slt`: after a `----------` line, blank-line separated blocks of `Key = value`.
pub(crate) fn parse_sevenz_list(text: &str) -> Vec<Member> {
    let mut members = Vec::new();
    let mut in_entries = false;
    let mut block = SevenZBlock::default();
    for line in text.lines() {
        if members.len() >= MAX_LIST_ENTRIES {
            break;
        }
        if !in_entries {
            in_entries = line.starts_with("----------");
            continue;
        }
        let Some((key, value)) = line.split_once(" = ") else {
            if line.trim().is_empty() {
                members.extend(std::mem::take(&mut block).into_member());
            }
            continue;
        };
        match key {
            "Path" => {
                // Tolerate a missing blank line between blocks.
                members.extend(std::mem::take(&mut block).into_member());
                block.path = Some(value.to_string());
            }
            "Size" => block.size = value.trim().parse().unwrap_or(0),
            "Attributes" => block.attributes = value.to_string(),
            "Folder" => block.folder = value.trim() == "+",
            _ => {}
        }
    }
    members.extend(block.into_member());
    members.truncate(MAX_LIST_ENTRIES);
    members
}

// ---- shared run context ---------------------------------------------------------------

/// What every tool call of one install shares: the cancel flag and, for tests, a `$PATH`
/// holding fake tools. Keeps the archive and download code from threading both separately.
#[derive(Debug, Clone)]
pub(crate) struct ToolCtx {
    pub path: Option<OsString>,
    pub cancel: Arc<AtomicBool>,
}

impl ToolCtx {
    pub(crate) fn new(cancel: Arc<AtomicBool>) -> Self {
        ToolCtx { path: None, cancel }
    }

    pub(crate) fn apply(&self, mut inv: Invocation) -> Invocation {
        inv.cancel = Some(self.cancel.clone());
        if let Some(path) = &self.path {
            inv.path = Some(path.clone());
        }
        inv
    }

    pub(crate) fn run(&self, inv: Invocation) -> Result<Output, ToolError> {
        run(self.apply(inv))
    }
}

// ---- long-lived children ------------------------------------------------------------------

/// What a desktop child (a GTK window) may inherit, besides `extra`: the display, the session
/// bus and runtime folder, the user's data and cache folders and language (it drives a web
/// page's Accept-Language and input), the input method (dead keys, compose), the desktop's
/// scale, and the sound server.
const LONG_LIVED_ENV: [&str; 19] = [
    "SystemRoot",
    "PATH",
    "HOME",
    "DISPLAY",
    "XAUTHORITY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_DIRS",
    "PULSE_SERVER",
    "LANG",
    "LANGUAGE",
    "GTK_IM_MODULE",
    "XMODIFIERS",
    "GDK_SCALE",
    "GDK_DPI_SCALE",
];

/// Names a desktop child may inherit by prefix: WebKitGTK's own switches (which GPU renders,
/// the DMA-BUF renderer, compositing), so a workaround set in the user's shell reaches the
/// web view.
const LONG_LIVED_ENV_PREFIXES: [&str; 1] = ["WEBKIT_"];

/// The environment of a long-lived child: the allowed names of `ours` (the app's own
/// environment), then `extra` (which wins).
pub(crate) fn long_lived_env(
    ours: impl IntoIterator<Item = (OsString, OsString)>,
    extra: &[(&str, &OsStr)],
) -> Vec<(OsString, OsString)> {
    let allowed = |name: &str| {
        LONG_LIVED_ENV.contains(&name)
            || LONG_LIVED_ENV_PREFIXES.iter().any(|p| name.starts_with(p))
    };
    let mut env: Vec<(OsString, OsString)> = ours
        .into_iter()
        .filter(|(name, _)| {
            name.to_str()
                .is_some_and(|n| allowed(n) && !extra.iter().any(|(k, _)| *k == n))
        })
        .collect();
    env.extend(
        extra
            .iter()
            .map(|(k, v)| (OsString::from(k), v.to_os_string())),
    );
    env
}

/// A child spawned by `spawn_long_lived`; dropping it kills and reaps the process.
pub(crate) struct LongLivedChild {
    child: Child,
    pub stdin: Option<std::process::ChildStdin>,
    pub stdout: Option<std::process::ChildStdout>,
    pub stderr: Option<std::process::ChildStderr>,
}

impl LongLivedChild {
    /// The exit status once it has exited (reaped), else `None`.
    pub(crate) fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }
}

impl Drop for LongLivedChild {
    fn drop(&mut self) {
        if self.exited().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Starts `program` with `args` and the environment `long_lived_env` gives for `extra`.
pub(crate) fn spawn_long_lived(
    program: &Path,
    args: &[&str],
    extra: &[(&str, &OsStr)],
) -> std::io::Result<LongLivedChild> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env_clear()
        .envs(long_lived_env(std::env::vars_os(), extra))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    Ok(LongLivedChild {
        stdin: child.stdin.take(),
        stdout: child.stdout.take(),
        stderr: child.stderr.take(),
        child,
    })
}

/// Shows `dir` in the system's file manager. The opener may live as long as the window it
/// opens, so it is not waited for here: a thread of its own reaps it. Stdio is `/dev/null`,
/// the environment inherited (the opener needs the user's display and session bus).
#[cfg(not(test))]
pub(crate) fn show_folder(dir: &Path) -> Result<(), ToolError> {
    let program = which(Tool::FileManager).ok_or(ToolError::NotFound(Tool::FileManager))?;
    let mut cmd = Command::new(program);
    cmd.arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = spawn_retrying(&mut cmd)?;
    // no settings on this thread: waits for a child process
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Tests never open a window: the folder is recorded on this thread instead
/// (`take_shown_folders`).
#[cfg(test)]
pub(crate) fn show_folder(dir: &Path) -> Result<(), ToolError> {
    SHOWN_FOLDERS.with(|shown| shown.borrow_mut().push(dir.to_path_buf()));
    Ok(())
}

#[cfg(test)]
thread_local! {
    static SHOWN_FOLDERS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The folders `show_folder` was asked for on this thread since the last call.
#[cfg(test)]
pub(crate) fn take_shown_folders() -> Vec<PathBuf> {
    SHOWN_FOLDERS.with(|shown| std::mem::take(&mut *shown.borrow_mut()))
}

/// A plugin host child (`plugin_sandbox/`): our own binary running one hosted plugin. Dropping
/// it kills and reaps the process.
pub(crate) struct PluginHostChild {
    child: Child,
    /// The parent's end of the socket that is the child's fd 0.
    pub channel: crate::platform::channel::Channel,
}

impl PluginHostChild {
    pub(crate) fn id(&self) -> u32 {
        self.child.id()
    }

    /// The exit status once the child has exited (reaped), else `None`.
    pub(crate) fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }
}

impl Drop for PluginHostChild {
    fn drop(&mut self) {
        if self.exited().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Starts `program` with `args` as a plugin host: environment and stdout/stderr inherited
/// (a plugin needs the user's environment), `config` in the variable `config.0`, a socket as
/// fd 0, and `wire` sent over it. On std's `posix_spawn` path: no `pre_exec`, so the
/// spawn does not stall on the app's address space.
pub(crate) fn spawn_plugin_host(
    program: &Path,
    args: &[&str],
    config: (&str, &str),
    wire: &crate::plugin_sandbox::wire::Wire,
) -> std::io::Result<PluginHostChild> {
    let (ours, theirs) = crate::platform::channel::Channel::pair()?;
    let child = Command::new(program)
        .args(args)
        .env(config.0, config.1)
        .stdin(theirs.into_stdio())
        .spawn()?;
    // Built before the send, so a failed send still kills and reaps the child.
    let host = PluginHostChild {
        child,
        channel: ours,
    };
    crate::platform::process::end_with_this_process(&host.child)?;
    wire.send(&host.channel, &host.child)?;
    Ok(host)
}
