//! Loading a freshly downloaded plugin library runs its code (`clap_entry.init`, a VST3
//! `ModuleEntry`), and a bad one can crash the process. So the app first re-runs itself as a
//! child with `SLIMPHONIC_PROBE=<path>`: the child loads the file with the format's own
//! `plugins_in_file`, prints one JSON line and exits. A crash only kills the child, which the
//! parent reports as `Crashed`. The child opens no window or audio device, requests no
//! real-time priority and never touches the settings (`child_mode_entry` runs first in `main`,
//! like `app_smoke`'s mode switch).
//!
//! The later in-process load of an installed file is guarded differently: `Quarantine` leaves
//! a marker file behind while the load runs, so a crash there is found at the next start-up.

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use super::tools::{self, Invocation, ToolError};
use crate::plugin_format::{extensions_in_prose, HostedKind, PluginFormat};
use crate::AnyPluginInfo;

/// The environment variable that turns the process into a probe child.
pub(crate) const PROBE_ENV: &str = "SLIMPHONIC_PROBE";
/// Precedes the JSON on its line, so stray plugin output around it cannot be mistaken for it.
const RESULT_MARKER: &str = "slimphonic-probe-result:";
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// A document of this size holds hundreds of plugins; anything past it is not a plugin list.
const STDOUT_CAP: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProbedPlugin {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub features: Vec<String>,
    pub kind: HostedKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProbeResult {
    Ok(Vec<ProbedPlugin>),
    /// The child loaded fine but the library is not a usable plugin (the dlerror or reason).
    Rejected(String),
    /// The child died while loading: the signal number, or the exit code when it exited.
    Crashed {
        signal_or_code: Option<i32>,
    },
    TimedOut,
    /// The probe itself could not run, or printed something unreadable.
    Unusable(String),
}

impl fmt::Display for ProbeResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProbeResult::Ok(plugins) => write!(f, "{} plugin(s) found", plugins.len()),
            ProbeResult::Rejected(why) => write!(f, "not a usable plugin: {why}"),
            ProbeResult::Crashed {
                signal_or_code: Some(n),
            } => write!(f, "crashed while loading (code {n})"),
            ProbeResult::Crashed {
                signal_or_code: None,
            } => f.write_str("crashed while loading"),
            ProbeResult::TimedOut => f.write_str("did not finish loading within 20 seconds"),
            ProbeResult::Unusable(why) => write!(f, "could not be checked: {why}"),
        }
    }
}

// ---- child side ----------------------------------------------------------------------

/// `Some(exit code)` when this process is a probe child: it has done its work and `main`
/// exits with the code. `None` for a normal start.
pub(crate) fn child_mode_entry() -> Option<i32> {
    let path = std::env::var_os(PROBE_ENV).filter(|p| !p.is_empty())?;
    let line = run_child(Path::new(&path));
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{RESULT_MARKER}{line}");
    let _ = out.flush();
    Some(0)
}

/// Loads `path` and returns the one-line JSON document the parent parses. A panic inside the
/// load is reported as an error; a crash cannot be caught and ends the process.
pub(crate) fn run_child(path: &Path) -> String {
    let loaded = std::panic::catch_unwind(|| load_plugins(path))
        .unwrap_or_else(|_| Err("the plugin library panicked while loading".to_string()));
    match loaded {
        Ok(plugins) => json!({ "ok": true, "plugins": plugins }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
    .to_string()
}

/// Loads `path` with the `plugins_in_file` of the catalogue format whose probe extensions
/// name it.
fn load_plugins(path: &Path) -> Result<Vec<Value>, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let formats = || {
        PluginFormat::catalogue_formats().filter_map(|f| {
            let catalogue = f.spec().catalogue.as_ref()?;
            Some((f, catalogue.probe_extensions))
        })
    };
    let Some((format, _)) = formats().find(|(_, exts)| exts.contains(&ext)) else {
        let known: Vec<&str> = formats()
            .flat_map(|(_, exts)| exts.iter().copied())
            .collect();
        return Err(format!("not a {} file", extensions_in_prose(&known)));
    };
    Ok((format.spec().plugins_in_file)(path)?
        .iter()
        .map(probed_json)
        .collect())
}

/// One plugin as the parent reads it (`ProbedPlugin`); `sub_categories` only where the format
/// has them.
fn probed_json(plugin: &AnyPluginInfo) -> Value {
    let mut value = json!({
        "id": plugin.key_id(),
        "name": plugin.name(),
        "vendor": plugin.vendor(),
        "kind": plugin.kind().label(),
        "features": plugin.features(),
    });
    if let Some(sub_categories) = plugin.sub_categories() {
        value["sub_categories"] = json!(sub_categories);
    }
    value
}

// ---- parent side ---------------------------------------------------------------------

/// Arguments the re-executed binary gets. A test binary would otherwise run its whole suite;
/// it is pointed at the one test that performs the child's work (see `probe_tests.rs`).
fn child_args() -> Vec<&'static str> {
    if cfg!(test) {
        vec![
            "--exact",
            "web_catalog::probe_tests::probe_child_entry",
            "--nocapture",
            "--test-threads=1",
        ]
    } else {
        Vec::new()
    }
}

/// Where a plugin looks for its folders on Windows as it loads; without them it may refuse to.
#[cfg(windows)]
const WINDOWS_FOLDERS: [&str; 9] = [
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "CommonProgramFiles",
];

/// The child that checks `path`.
pub(super) fn invocation(exe: PathBuf, path: &Path) -> Invocation {
    let mut invocation = Invocation::for_program(exe, child_args())
        .env(PROBE_ENV, path.as_os_str())
        .with_timeout(PROBE_TIMEOUT);
    invocation.stdout_cap = STDOUT_CAP;
    #[cfg(windows)]
    for name in WINDOWS_FOLDERS {
        if let Some(value) = std::env::var_os(name) {
            invocation = invocation.env(name, value);
        }
    }
    invocation
}

/// Checks `path` in a child process.
pub(crate) fn probe(path: &Path) -> ProbeResult {
    let exe = match crate::platform::process::own_executable() {
        Ok(exe) => exe,
        Err(e) => return ProbeResult::Unusable(format!("cannot find own executable: {e}")),
    };
    match tools::run_raw(invocation(exe, path)) {
        Ok(out) if out.status.success() => parse_child_output(&out.stdout),
        Ok(out) => ProbeResult::Crashed {
            signal_or_code: crate::platform::process::exit_signal(&out.status)
                .or(out.status.code()),
        },
        Err(ToolError::Timeout(_)) => ProbeResult::TimedOut,
        Err(e) => ProbeResult::Unusable(e.to_string()),
    }
}

/// The child's JSON: what follows the last `RESULT_MARKER`. A plugin may print to stdout while
/// loading, and a test harness prefixes its own text to the line.
fn parse_child_output(stdout: &str) -> ProbeResult {
    let Some(line) = stdout.lines().rev().find_map(|l| {
        l.find(RESULT_MARKER)
            .map(|at| &l[at + RESULT_MARKER.len()..])
    }) else {
        return ProbeResult::Unusable("the probe printed no result".into());
    };
    let Ok(doc) = serde_json::from_str::<Value>(line) else {
        return ProbeResult::Unusable("the probe printed unreadable output".into());
    };
    if doc["ok"] == json!(false) {
        let why = doc["error"].as_str().unwrap_or("unknown error");
        return ProbeResult::Rejected(why.to_string());
    }
    let Some(list) = doc["plugins"].as_array() else {
        return ProbeResult::Unusable("the probe result has no plugin list".into());
    };
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_string();
    ProbeResult::Ok(
        list.iter()
            .map(|p| ProbedPlugin {
                id: text(p, "id"),
                name: text(p, "name"),
                vendor: text(p, "vendor"),
                features: p["features"]
                    .as_array()
                    .map(|f| {
                        f.iter()
                            .filter_map(|s| s.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
                kind: p["kind"]
                    .as_str()
                    .and_then(HostedKind::from_label)
                    .unwrap_or(HostedKind::Effect),
            })
            .collect(),
    )
}

// ---- quarantine ----------------------------------------------------------------------

/// Markers for in-process loads that have not returned. A marker still on disk at start-up
/// means the process died inside that load, so the file is not loaded again.
pub(crate) struct Quarantine {
    dir: PathBuf,
}

/// Removes its marker when the load returned (or unwound).
pub(crate) struct Guard {
    marker: PathBuf,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.marker);
    }
}

impl Quarantine {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Quarantine { dir }
    }

    /// `<settings dir>/quarantine`, or `None` without a home directory. In a test, `None`
    /// unless the test redirected the settings folder: the developer's own markers are
    /// neither read nor written.
    pub(crate) fn in_settings() -> Option<Self> {
        #[cfg(test)]
        if !crate::settings::test_settings_dir_redirected() {
            return None;
        }
        crate::settings::settings_dir().map(|d| Quarantine::new(d.join("quarantine")))
    }

    fn marker_for(&self, path: &Path, kind: MarkerKind) -> PathBuf {
        let name: String = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .take(64)
            .collect();
        self.dir.join(format!(
            "{name}-{:016x}{}.json",
            crate::names::fnv1a(path.as_os_str().as_encoded_bytes()),
            kind.file_infix()
        ))
    }

    /// Writes the marker. Fails if it cannot, in which
    /// case the caller should not load in-process.
    pub(crate) fn arm(&self, path: &Path) -> Result<Guard, String> {
        self.arm_kind(path, MarkerKind::Load)
    }

    /// The marker of a first editor creation: a left one means the process died inside the
    /// plugin's GUI, not its load, so the plugin still loads (`editor_marks`).
    pub(crate) fn arm_editor(&self, path: &Path) -> Result<Guard, String> {
        self.arm_kind(path, MarkerKind::Editor)
    }

    fn arm_kind(&self, path: &Path, kind: MarkerKind) -> Result<Guard, String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let marker = self.marker_for(path, kind);
        let written_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let body = json!({
            "path": path.to_string_lossy(),
            "written_at": written_at,
            "kind": kind.name(),
        });
        let write = || -> std::io::Result<()> {
            let mut file = std::fs::File::create(&marker)?;
            // No fsync: the marker only has to outlive a crash of this process, which the page
            // cache does, and every library is armed now (50 syncs cost ~140 ms a start-up).
            file.write_all(body.to_string().as_bytes())
        };
        write().map_err(|e| format!("{}: {e}", marker.display()))?;
        Ok(Guard { marker })
    }

    /// The files whose load never finished.
    pub(crate) fn pending(&self) -> Vec<PathBuf> {
        self.left_behind(MarkerKind::Load, |_| true)
    }

    /// The pending files the user has not been told about yet: a file that stays
    /// quarantined is announced once, not at every start.
    pub(crate) fn unreported(&self) -> Vec<PathBuf> {
        self.left_behind(MarkerKind::Load, |doc| doc["reported"] != json!(true))
    }

    /// Notes in their markers that the user has been told. The marker goes with the file's
    /// release, so a file that crashes again is news again.
    pub(crate) fn mark_reported(&self, files: &[PathBuf]) {
        for file in files {
            let marker = self.marker_for(file, MarkerKind::Load);
            let Some(mut doc) = std::fs::read_to_string(&marker)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            else {
                continue;
            };
            doc["reported"] = json!(true);
            let _ = std::fs::write(&marker, doc.to_string());
        }
    }

    /// The files whose first editor creation never finished.
    pub(crate) fn pending_editors(&self) -> Vec<PathBuf> {
        self.left_behind(MarkerKind::Editor, |_| true)
    }

    fn left_behind(&self, kind: MarkerKind, wanted: impl Fn(&Value) -> bool) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for entry in entries.flatten() {
            let Some(doc) = std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            else {
                continue;
            };
            let marker_kind = doc["kind"].as_str().unwrap_or(MarkerKind::Load.name());
            let Some(path) = doc["path"].as_str().map(PathBuf::from) else {
                continue;
            };
            let this_kind = if marker_kind == MarkerKind::Editor.name() {
                MarkerKind::Editor
            } else {
                MarkerKind::Load
            };
            // A marker under a name this build would not give it could never be released
            // by name: it goes.
            if entry.path() != self.marker_for(&path, this_kind) {
                let _ = std::fs::remove_file(entry.path());
                continue;
            }
            if marker_kind == kind.name() && wanted(&doc) {
                found.push(path);
            }
        }
        found.sort();
        found
    }

    /// Forgets a left-behind marker (the user has been told, or removed the file).
    pub(crate) fn clear(&self, path: &Path) {
        let _ = std::fs::remove_file(self.marker_for(path, MarkerKind::Load));
    }

    /// Forgets a left-behind editor marker (the user pressed Retry, or "try again").
    pub(crate) fn clear_editor(&self, path: &Path) {
        let _ = std::fs::remove_file(self.marker_for(path, MarkerKind::Editor));
    }
}

/// What a marker guards: a library load, or a plugin's first editor creation.
#[derive(Clone, Copy)]
enum MarkerKind {
    Load,
    Editor,
}

impl MarkerKind {
    fn name(self) -> &'static str {
        match self {
            MarkerKind::Load => "load",
            MarkerKind::Editor => "editor",
        }
    }

    fn file_infix(self) -> &'static str {
        match self {
            MarkerKind::Load => "",
            MarkerKind::Editor => ".editor",
        }
    }
}

/// What a scan arms markers for and the quarantine they go into: `arm` is a
/// `plugin_library::ScanSafety::arm`, so a library's marker exists only while that library
/// loads, and a crash leaves the marker of the one library alone. Every library is watched but
/// the bundled plugins; a web-installed one is marked by its installed file (a bundle, not
/// the binary inside), any other by the path the scan opens.
pub(crate) struct QuarantineWatch<'a> {
    quarantine: &'a Quarantine,
    /// (canonical path, the path as recorded) of the web-installed files: the marker names
    /// the recorded one, which is what `pending` hands back and the scans skip.
    web_installed: Vec<(PathBuf, PathBuf)>,
}

impl<'a> QuarantineWatch<'a> {
    pub(crate) fn new(
        quarantine: &'a Quarantine,
        web_installed: impl IntoIterator<Item = PathBuf>,
    ) -> Self {
        let web_installed = web_installed
            .into_iter()
            .map(|f| (canonical(&f), f))
            .collect();
        QuarantineWatch {
            quarantine,
            web_installed,
        }
    }

    /// Arms the marker of the library `library` is or lies in, or `None` for a bundled
    /// plugin. A marker that cannot be written is logged and the load goes ahead without the
    /// safety net: never block the app on a marker.
    pub(crate) fn arm(&self, library: &Path) -> Option<Guard> {
        let canonical_library = canonical(library);
        let file = match self
            .web_installed
            .iter()
            .find(|(c, _)| canonical_library.starts_with(c))
        {
            Some((_, file)) => file,
            None if crate::clap_host::is_bundled_plugin_path(library) => return None,
            // A VST3 is marked and named by its bundle folder, not the binary inside it.
            None => library
                .ancestors()
                .find(|a| a.extension().is_some_and(|e| e == "vst3"))
                .unwrap_or(library),
        };
        match self.quarantine.arm(file) {
            Ok(guard) => Some(guard),
            Err(why) => {
                eprintln!("Plugin scan: no quarantine marker: {why}");
                None
            }
        }
    }
}

fn canonical(path: &Path) -> PathBuf {
    crate::platform::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod probed_json_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn each_format_reports_what_the_parent_reads() {
        let clap = AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
            plugin_id: "org.a.b".into(),
            name: "B".into(),
            vendor: "A".into(),
            features: vec!["instrument".into()],
            ..Default::default()
        }));
        assert_eq!(
            probed_json(&clap),
            json!({"id": "org.a.b", "name": "B", "vendor": "A", "kind": "instrument",
                   "features": ["instrument"]})
        );
        let mut class_id = [0u8; 16];
        class_id[15] = 0x0f;
        let vst3 = AnyPluginInfo::from_arc(Arc::new(crate::vst3_host::Vst3PluginInfo {
            so_path: "/x.so".into(),
            class_id,
            name: "V".into(),
            is_instrument: false,
            sub_categories: "Fx|Delay".into(),
            replaces: Vec::new(),
        }));
        assert_eq!(
            probed_json(&vst3),
            json!({"id": "0000000000000000000000000000000f", "name": "V", "vendor": "",
                   "kind": "effect", "features": [], "sub_categories": "Fx|Delay"})
        );
    }

    #[test]
    fn the_parent_reads_back_each_kind_the_child_reports() {
        for (features, kind) in [
            (&["instrument"][..], HostedKind::Instrument),
            (&["audio-effect"], HostedKind::Effect),
            (&["instrument", "note-effect"], HostedKind::MidiEffect),
        ] {
            let plugin = AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
                plugin_id: "org.a.b".into(),
                features: features.iter().map(|f| f.to_string()).collect(),
                ..Default::default()
            }));
            let doc = json!({ "ok": true, "plugins": [probed_json(&plugin)] });
            let ProbeResult::Ok(read) = parse_child_output(&format!("{RESULT_MARKER}{doc}")) else {
                panic!("{features:?} did not parse");
            };
            assert_eq!(read[0].kind, kind, "{features:?}");
        }
    }

    #[test]
    fn an_unknown_extension_names_the_ones_it_knows() {
        let why = load_plugins(Path::new("/x/plugin.lv2")).unwrap_err();
        assert_eq!(why, "not a .clap, .vst3 or .so file");
    }
}
