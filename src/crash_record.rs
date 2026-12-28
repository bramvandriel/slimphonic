//! Where the last run died. `platform::signals::install_crash_recorder` leaves one file per
//! crashed run, `~/.cache/slimphonic/crashes/<pid>.crash` (layout: `signals.rs`); the next
//! start reads each, says where in the Status line and on stderr (so in the app log), and
//! deletes it. A crash in a third-party plugin also turns its Crash protection (sandbox) on,
//! for every plugin in its file, before the session's plugins load (`Verdict::protect`).
//!
//! Attribution reads the record's copy of `/proc/self/maps`. The library holding the
//! instruction pointer is where it died, unless that is a system library (libc, libstdc++,
//! libGL ...): then the first stack word inside code of a non-system file names it, as
//! "probably". The offset is file-relative, for `addr2line -e <file> -f 0x<offset>`. A Windows
//! record lists the loaded modules in the same form, each one whole: its offset is relative to
//! the module's base, and a pointer into its data on the stack counts as code.
//!
//! An exit record (`install_exit_recorder`: something called `exit` while the app ran) has no
//! instruction; its stack starts in our own hook and libc's exit path, so the scan skips to the
//! first system-library word and names the first suspect after it as the caller of `exit`.

use std::borrow::Cow;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::platform::signals::{
    RecordHeader, EXCEPTION_RECORD_SIGNAL, EXIT_RECORD_SIGNAL, HEADER_BYTES, MAX_STACK_WORDS,
};
use crate::platform::stdout::local_time;
use crate::plugin_format::AnyPluginInfo;
use crate::plugin_key::PluginKey;
use crate::plugin_prefs::PluginPrefs;

/// A record is a few hundred KB (the maps of a process with plugins loaded); anything past
/// this is not one.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_REPORTED_FRAMES: usize = 5;
/// Files under these, as text prefixes (so `/usr/lib64` and `/lib64` too), are the system's.
const SYSTEM_DIRS: [&str; 2] = ["/usr/lib", "/lib"];
/// The same for a Windows path past its drive letter, in `comparable` form.
const WINDOWS_SYSTEM_DIRS: [&str; 3] = [
    "/windows/system32/",
    "/windows/syswow64/",
    "/windows/winsxs/",
];

/// `~/.cache/slimphonic/crashes`.
pub(crate) fn directory() -> Option<PathBuf> {
    Some(crate::app_log::cache_dir()?.join("crashes"))
}

/// In the GUI run, starts recording this run's crash; a smoke run's is reported by the next
/// normal start.
pub(crate) fn install_for_gui_run() {
    if let Some(dir) = directory() {
        crate::platform::signals::install_crash_recorder(
            &dir.join(format!("{}.crash", std::process::id())),
        );
        // The smoke guard ends a failed run with an `exit` of its own, which is no plugin's.
        if crate::app_smoke::requested() {
            return;
        }
        let marker = crate::settings::sessions_dir().map(|sessions| {
            crate::app_state::session_marker::file_for(
                &sessions,
                crate::app_state::session_marker::own_nonce(),
            )
        });
        crate::platform::signals::install_exit_recorder(marker.as_deref());
    }
}

/// One scanned plugin file, as the attribution knows it.
pub(crate) struct KnownPlugin {
    pub(crate) name: String,
    /// The `.clap` / `.so` file, or the VST3 bundle folder holding it.
    pub(crate) path: PathBuf,
    pub(crate) bundled: bool,
    /// What its sandbox pref is kept under; `None` for LADSPA, which has no `PluginKey`.
    pub(crate) key: Option<PluginKey>,
}

pub(crate) fn known_plugins(scanned: &[AnyPluginInfo]) -> Vec<KnownPlugin> {
    scanned
        .iter()
        .map(|p| KnownPlugin {
            name: p.name().to_string(),
            path: p.path().to_path_buf(),
            bundled: p.is_bundled(),
            key: p.source().key(),
        })
        .collect()
}

/// At start-up, before the session's plugins load: reads and deletes every record left by an
/// earlier run, sandboxes the third-party plugin each names in `prefs`, prints each one's block
/// on stderr and returns the Status lines; `last` gets the newest one's summary for About and
/// the problem report. Does nothing in tests and in the smoke run.
pub(crate) fn report_previous(
    scanned: &[AnyPluginInfo],
    prefs: &mut PluginPrefs,
    last: &mut Option<String>,
) -> Vec<String> {
    if cfg!(test) || crate::app_smoke::requested() {
        return Vec::new();
    }
    let Some(dir) = directory() else {
        return Vec::new();
    };
    let own = crate::platform::process::own_executable().unwrap_or_default();
    report_directory(&dir, &known_plugins(scanned), &own, prefs, last)
}

fn report_directory(
    dir: &Path,
    known: &[KnownPlugin],
    own_executable: &Path,
    prefs: &mut PluginPrefs,
    last: &mut Option<String>,
) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "crash"))
        .collect();
    files.sort();
    let mut lines = Vec::new();
    let mut newest = std::time::UNIX_EPOCH;
    for file in files {
        let written = std::fs::metadata(&file).and_then(|m| m.modified());
        let written = written.unwrap_or(std::time::UNIX_EPOCH);
        let record = read_capped(&file).and_then(|bytes| Record::parse(&bytes));
        let _ = std::fs::remove_file(&file);
        match record {
            Some(record) => {
                let verdict = record.attribute(known, own_executable);
                let protection = verdict.protect(known, prefs);
                eprintln!("{}{}", verdict.block(), protection.log_line());
                lines.push(protection.status_line(verdict.status_line()));
                if written >= newest {
                    newest = written;
                    *last = Some(record.summary(&verdict, written));
                }
            }
            None => {
                eprintln!(
                    "[slimphonic] a crash record could not be read: {}",
                    file.display()
                );
                lines.push("A crash record could not be read".to_string());
            }
        }
    }
    lines
}

fn read_capped(file: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(MAX_FILE_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// One line of the maps text.
#[derive(Debug, PartialEq, Eq)]
struct Mapping {
    start: u64,
    end: u64,
    executable: bool,
    offset: u64,
    path: Option<String>,
}

impl Mapping {
    fn parse(line: &str) -> Option<Self> {
        let (range, rest) = line.split_once(' ')?;
        let (start, end) = range.split_once('-')?;
        let mut fields = rest.splitn(5, ' ');
        let permissions = fields.next()?;
        let offset = fields.next()?;
        let _device_and_inode = (fields.next()?, fields.next()?);
        let path = fields.next().map(str::trim).filter(|p| !p.is_empty());
        Some(Mapping {
            start: u64::from_str_radix(start, 16).ok()?,
            end: u64::from_str_radix(end, 16).ok()?,
            executable: permissions.as_bytes().get(2) == Some(&b'x'),
            offset: u64::from_str_radix(offset, 16).ok()?,
            path: path.map(|p| p.strip_suffix(" (deleted)").unwrap_or(p).to_string()),
        })
    }

    fn file_offset(&self, address: u64) -> u64 {
        address - self.start + self.offset
    }
}

/// A parsed crash record. Every size in the file is clamped to what the file holds.
struct Record {
    header: RecordHeader,
    stack: Vec<u64>,
    maps: Vec<Mapping>,
}

impl Record {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let header = RecordHeader::parse(bytes)?;
        let words = (header.stack_words as usize).min(MAX_STACK_WORDS);
        let stack_end = HEADER_BYTES.checked_add(words * 8)?;
        let stack = bytes
            .get(HEADER_BYTES..stack_end)?
            .as_chunks::<8>()
            .0
            .iter()
            .map(|word| u64::from_ne_bytes(*word))
            .collect();
        let maps = String::from_utf8_lossy(&bytes[stack_end..])
            .lines()
            .filter_map(Mapping::parse)
            .collect();
        Some(Record {
            header,
            stack,
            maps,
        })
    }

    fn mapping_at(&self, address: u64, code_only: bool) -> Option<&Mapping> {
        self.maps
            .iter()
            .find(|m| (m.start..m.end).contains(&address) && (m.executable || !code_only))
    }

    /// The file that holds `address` and who owns it; `None` for the system's files, anonymous
    /// memory and the special regions (`[vdso]`).
    fn suspect(
        &self,
        address: u64,
        code_only: bool,
        known: &[KnownPlugin],
        own_executable: &Path,
    ) -> Option<Suspect> {
        let mapping = self.mapping_at(address, code_only)?;
        let path = mapping.path.as_deref();
        let path = path.filter(|p| p.starts_with('/') || is_windows_path(p))?;
        let file = file_name(path).to_string();
        let path = &*comparable(Path::new(path));
        let mut third_party = None;
        // Known files first: a system-wide plugin install lives under /usr/lib/clap.
        let label = if path == comparable(own_executable) {
            "Slimphonic's own code".to_string()
        } else if let Some(plugin) = known.iter().find(|k| path.starts_with(comparable(&k.path))) {
            if plugin.bundled {
                // Known, accepted (2026-11-13): a crash in a bundled plugin is named here but
                // the Status line never asks the user to report it.
                format!("{} (built in)", plugin.name)
            } else {
                third_party = Some(plugin.path.clone());
                plugin.name.clone()
            }
        } else if under_system_dirs(path) {
            return None;
        } else {
            file.clone()
        };
        Some(Suspect {
            label,
            file,
            offset: mapping.file_offset(address),
            third_party,
        })
    }

    fn is_exit(&self) -> bool {
        self.header.signal == EXIT_RECORD_SIGNAL
    }

    /// Whether `word` is in the code of a system library (no plugin, not our own file).
    fn in_system_code(&self, word: u64, known: &[KnownPlugin], own_executable: &Path) -> bool {
        self.mapping_at(word, true)
            .and_then(|m| m.path.as_deref())
            .is_some_and(|p| under_system_dirs(Path::new(p)))
            && self.suspect(word, true, known, own_executable).is_none()
    }

    /// The stack words the attribution scans: all of a crash's; of an exit record only those
    /// after the first system-library word, since the words below it are our own exit hook's
    /// frames and the first suspect after libc's exit path is whoever called `exit`.
    fn scanned_stack(&self, known: &[KnownPlugin], own_executable: &Path) -> &[u64] {
        if !self.is_exit() {
            return &self.stack;
        }
        self.stack
            .iter()
            .position(|w| self.in_system_code(*w, known, own_executable))
            .map_or(&[], |libc| &self.stack[libc + 1..])
    }

    /// "SIGSEGV in Vital.clap, 2026-12-24 18:03", for a report the user publishes: a file's
    /// name, never a path, and only a file of code (an instruction pointer gone astray can
    /// sit in a mapped sample or song).
    fn summary(&self, verdict: &Verdict, written: SystemTime) -> String {
        let what = if verdict.is_exit() {
            "exit call".to_string()
        } else {
            cause(verdict.signal, verdict.code)
        };
        let code = verdict.probably
            || verdict.is_exit()
            || self.mapping_at(self.header.instruction, true).is_some();
        let culprit = verdict.culprit.as_ref().filter(|_| code);
        let file = culprit.map_or("unplaced code", |c| &c.file);
        let t = local_time(written);
        format!(
            "{what} in {file}, {} {:02}:{:02}",
            t.date_string(),
            t.hour,
            t.minute
        )
    }

    fn attribute(&self, known: &[KnownPlugin], own_executable: &Path) -> Verdict {
        let header = &self.header;
        let instruction_file = self
            .mapping_at(header.instruction, false)
            .and_then(|m| Some(file_name(m.path.as_deref()?).to_string()));
        let instruction_offset = self
            .mapping_at(header.instruction, false)
            .map(|m| m.file_offset(header.instruction));
        let mut frames: Vec<Suspect> = Vec::new();
        for word in self.scanned_stack(known, own_executable) {
            if frames.len() == MAX_REPORTED_FRAMES {
                break;
            }
            if let Some(frame) = self.suspect(*word, true, known, own_executable) {
                frames.push(frame);
            }
        }
        let at_instruction = self.suspect(header.instruction, false, known, own_executable);
        // An exit record has no instruction: its first frame past libc's exit path is the
        // caller itself, not a guess.
        let (culprit, probably) = match at_instruction {
            Some(s) => (Some(s), false),
            None => (frames.first().cloned(), !self.is_exit()),
        };
        Verdict {
            signal: header.signal,
            code: header.code,
            fault_address: header.fault_address,
            thread: thread_name(&header.thread),
            instruction: header.instruction,
            instruction_file,
            instruction_offset,
            culprit,
            probably,
            frames,
        }
    }
}

/// Files under `SYSTEM_DIRS` or `WINDOWS_SYSTEM_DIRS`, the libraries the scan looks past.
fn under_system_dirs(path: &Path) -> bool {
    let path = comparable(path);
    let text = path.to_string_lossy();
    if is_windows_path(&text) {
        return WINDOWS_SYSTEM_DIRS.iter().any(|d| text[2..].starts_with(d));
    }
    SYSTEM_DIRS.iter().any(|d| text.starts_with(d))
}

/// Told by the text, not by the host: `C:\..`, `C:/..`, `\\server\..` (a maps line's path starts
/// with `/`).
fn is_windows_path(path: &str) -> bool {
    path.as_bytes().get(1) == Some(&b':') || path.starts_with(r"\\")
}

fn file_name(path: &str) -> &str {
    let separators: &[char] = if is_windows_path(path) {
        &['\\', '/']
    } else {
        &['/']
    };
    path.rsplit(separators).next().unwrap_or(path)
}

/// `path` as it is compared: a Windows one in lower case with `/` between its parts, since the
/// loader and the plugin scan may spell one file differently.
fn comparable(path: &Path) -> Cow<'_, Path> {
    let text = path.to_string_lossy();
    if !is_windows_path(&text) {
        return Cow::Borrowed(path);
    }
    Cow::Owned(text.replace('\\', "/").to_lowercase().into())
}

fn thread_name(raw: &[u8]) -> String {
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).trim().to_string()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Suspect {
    /// "Vital", "Slim Gate (built in)", "Slimphonic's own code" or a file name.
    label: String,
    file: String,
    offset: u64,
    /// The scanned file of the third-party plugin it is in (`KnownPlugin::path`).
    third_party: Option<PathBuf>,
}

impl Suspect {
    fn at(&self) -> String {
        format!("{} +{:#x}", self.file, self.offset)
    }
}

#[derive(Debug)]
struct Verdict {
    signal: i32,
    code: i32,
    fault_address: u64,
    thread: String,
    instruction: u64,
    instruction_file: Option<String>,
    instruction_offset: Option<u64>,
    culprit: Option<Suspect>,
    /// The culprit came from the stack, not the instruction pointer.
    probably: bool,
    frames: Vec<Suspect>,
}

/// What killed the run, for the Status line, the log and the problem report.
fn cause(signal: i32, code: i32) -> String {
    if signal != EXCEPTION_RECORD_SIGNAL {
        return signal_name(signal);
    }
    match code as u32 {
        0xC000_0005 => "access violation".into(),
        0xC000_0006 => "in-page error".into(),
        0xC000_001D => "illegal instruction".into(),
        0xC000_008D..=0xC000_0093 => "floating-point error".into(),
        0xC000_0094 => "division by zero".into(),
        0xC000_00FD => "stack overflow".into(),
        0xC000_0374 => "heap corruption".into(),
        0xE06D_7363 => "uncaught C++ exception".into(),
        other => format!("exception 0x{other:08X}"),
    }
}

/// The Linux numbers of the five signals the recorder catches.
fn signal_name(signal: i32) -> String {
    match signal {
        4 => "SIGILL".into(),
        6 => "SIGABRT".into(),
        7 => "SIGBUS".into(),
        8 => "SIGFPE".into(),
        11 => "SIGSEGV".into(),
        other => format!("signal {other}"),
    }
}

impl Verdict {
    fn is_exit(&self) -> bool {
        self.signal == EXIT_RECORD_SIGNAL
    }

    /// "Slimphonic crashed last time (SIGSEGV) in Vital (Vital.clap +0x3a1f20), thread x", or
    /// for an exit record "Slimphonic was closed last time by an exit call in Vital (...)".
    fn status_line(&self) -> String {
        let head = if self.is_exit() {
            "Slimphonic was closed last time by an exit call".to_string()
        } else {
            format!(
                "Slimphonic crashed last time ({})",
                cause(self.signal, self.code)
            )
        };
        let thread = if self.thread.is_empty() {
            String::new()
        } else {
            format!(", thread {}", self.thread)
        };
        match &self.culprit {
            None => format!("{head}, in code it could not place{thread}"),
            Some(c) if self.probably => {
                let via = self
                    .instruction_file
                    .as_ref()
                    .map_or(String::new(), |f| format!(", via {f}"));
                format!("{head} probably in {} ({}{via}){thread}", c.label, c.at())
            }
            Some(c) => format!("{head} in {} ({}){thread}", c.label, c.at()),
        }
    }

    /// The fuller block for the log.
    fn block(&self) -> String {
        let thread = if self.thread.is_empty() {
            "?"
        } else {
            &self.thread
        };
        let mut text = if self.is_exit() {
            format!(
                "[slimphonic] exit record from an earlier run: exit status {}\n  thread: {thread}\n",
                self.code,
            )
        } else {
            format!(
                "[slimphonic] crash record from an earlier run: {} (code {}) at address {:#x}\n  thread: {thread}\n",
                cause(self.signal, self.code),
                self.code,
                self.fault_address,
            )
        };
        if !self.is_exit() {
            let place = match (&self.instruction_file, self.instruction_offset) {
                (Some(file), Some(offset)) => format!("{file} +{offset:#x}"),
                _ => "in no mapped file".to_string(),
            };
            text += &format!("  instruction {:#x}: {place}\n", self.instruction);
        }
        if self.frames.is_empty() {
            text += "  stack: no frames outside the system libraries\n";
        } else {
            let frames: Vec<String> = self.frames.iter().map(Suspect::at).collect();
            let past_exit = if self.is_exit() {
                " past libc's exit path"
            } else {
                ""
            };
            text += &format!(
                "  stack{past_exit}, outside the system libraries: {}\n",
                frames.join(", ")
            );
        }
        text += &format!("  verdict: {}", self.status_line());
        text
    }

    /// Turns Crash protection (sandbox) on for every plugin in the culprit's file when that is
    /// a third-party plugin, "probably" included: a wrong guess costs that plugin one buffer of
    /// latency, and the user can untick it. Bundled plugins, our own code and unknown files
    /// change nothing.
    fn protect(&self, known: &[KnownPlugin], prefs: &mut PluginPrefs) -> Protection {
        if !crate::plugin_sandbox::AVAILABLE {
            return Protection::Unchanged;
        }
        let Some(file) = self.culprit.as_ref().and_then(|c| c.third_party.as_ref()) else {
            return Protection::Unchanged;
        };
        let keys: Vec<PluginKey> = known
            .iter()
            .filter(|k| &k.path == file)
            .filter_map(|k| k.key.clone())
            .collect();
        if keys.is_empty() {
            return Protection::NoKey;
        }
        let saved = keys
            .iter()
            .map(|key| prefs.set_sandboxed(key, true))
            .fold(Ok(()), Result::and);
        Protection::TurnedOn { keys, saved }
    }
}

/// What a crash did to the sandbox prefs.
enum Protection {
    Unchanged,
    /// Every keyed plugin in the crashed file, now sandboxed; the first save error.
    TurnedOn {
        keys: Vec<PluginKey>,
        saved: Result<(), String>,
    },
    /// A third-party file whose plugins have no `PluginKey` to hold the pref (LADSPA).
    NoKey,
}

impl Protection {
    /// The verdict's Status line, with what this changed.
    fn status_line(&self, verdict: String) -> String {
        match self {
            Protection::Unchanged => verdict,
            Protection::NoKey => format!(
                "{verdict}. Crash protection (sandbox) cannot be turned on for a LADSPA plugin."
            ),
            Protection::TurnedOn { keys, saved } => {
                let (who, tab) = match keys.len() {
                    1 => ("It now runs".to_string(), "its Generic tab"),
                    2 => (
                        "It and the other plugin in its file now run".to_string(),
                        "their Generic tabs",
                    ),
                    n => (
                        format!("It and the {} other plugins in its file now run", n - 1),
                        "their Generic tabs",
                    ),
                };
                let unsaved = match saved {
                    Ok(()) => String::new(),
                    Err(e) => format!(
                        " The setting could not be saved ({e}), so this lasts until Slimphonic \
                         closes."
                    ),
                };
                format!(
                    "{verdict}. {who} with Crash protection (sandbox); untick it on {tab}.{unsaved}"
                )
            }
        }
    }

    /// The line the log block ends with, if any.
    fn log_line(&self) -> String {
        match self {
            Protection::Unchanged => String::new(),
            Protection::NoKey => "\n  crash protection: not available for LADSPA".to_string(),
            Protection::TurnedOn { keys, saved } => {
                let keys: Vec<String> = keys.iter().map(PluginKey::to_string).collect();
                let unsaved = match saved {
                    Ok(()) => String::new(),
                    Err(e) => format!(" (not saved: {e})"),
                };
                format!(
                    "\n  crash protection (sandbox) turned on for: {}{unsaved}",
                    keys.join(", ")
                )
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod child_tests;
#[cfg(test)]
mod tests;
#[cfg(all(test, windows))]
mod windows_child_tests;
