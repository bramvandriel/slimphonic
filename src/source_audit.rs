//! For the tests that scan source text (the button, field, dropdown, glyph and platform
//! audits): whether a file is a test module of its own. Those audits check production code
//! only: `production_lines` drops every `#[cfg(test)]` item inside a file and keeps the
//! code around it, and a file that is itself a test module (declared `#[cfg(test)] mod x;`
//! in its parent, or nested inside one) has no production code at all.

use std::path::{Path, PathBuf};

/// `path` below `base` as text with `/` separators on every system, so an audit compares it
/// with the `"src/ui/x.rs"` literals it lists (Windows would otherwise give `src\ui\x.rs`).
pub(crate) fn rel_slash(path: &Path, base: &Path) -> String {
    path.strip_prefix(base)
        .expect("the path lies below its base")
        .to_string_lossy()
        .replace('\\', "/")
}

/// Whether `path` (a `.rs` file under `src/`) is compiled only for tests.
pub(crate) fn is_test_module_file(path: &Path) -> bool {
    let Some((name, parent)) = declared_in(path) else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(&parent) else {
        return false;
    };
    // A test-only attribute, then `mod x;` with any visibility.
    let declarations =
        ["", "pub ", "pub(crate) ", "pub(super) "].map(|v| format!("{v}mod {name};"));
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let declared_for_tests = lines
        .windows(2)
        .any(|w| requires_test(w[0]) && declarations.contains(&w[1].to_string()));
    declared_for_tests || is_test_module_file(&parent)
}

/// Whether the line is `#[cfg(test)]` or a `#[cfg(all(..))]` with a plain `test` in its list;
/// `any(test, ..)` also ships, so it is not.
fn requires_test(line: &str) -> bool {
    let attribute: String = line.split_whitespace().collect();
    attribute == "#[cfg(test)]"
        || attribute
            .strip_prefix("#[cfg(all(")
            .and_then(|rest| rest.strip_suffix("))]"))
            .is_some_and(|list| list.split(',').any(|condition| condition == "test"))
}

/// The production lines of `source` as (1-based line number, line): every `requires_test`
/// item is dropped (a `mod x;` declaration, a `mod x { .. }` block, or any single fn, use,
/// const, impl or field) and everything after it is kept. A scan of lines, not a parse.
pub(crate) fn production_lines(source: &str) -> Vec<(usize, &str)> {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !requires_test(lines[i]) {
            out.push((i + 1, lines[i]));
            i += 1;
            continue;
        }
        let indent = &lines[i][..lines[i].len() - lines[i].trim_start().len()];
        i += 1;
        // Further attributes belong to the same item.
        while i < lines.len() && lines[i].trim_start().starts_with("#[") {
            i += 1;
        }
        let Some(first) = lines.get(i) else { break };
        let head = first.trim_start();
        let head = head.strip_prefix("pub(crate) ").unwrap_or(head);
        let head = head.strip_prefix("pub ").unwrap_or(head);
        if head.starts_with("mod ") && head.ends_with('{') {
            let close = format!("{indent}}}");
            while i < lines.len() && lines[i] != close {
                i += 1;
            }
            i += 1;
            continue;
        }
        let mut depth = 0i32;
        while i < lines.len() {
            let code = lines[i].split("//").next().unwrap_or("").trim_end();
            for c in code.chars() {
                match c {
                    '(' | '[' | '{' => depth += 1,
                    ')' | ']' | '}' => depth -= 1,
                    _ => {}
                }
            }
            i += 1;
            if depth <= 0 && (code.ends_with([';', ',', '}'])) {
                break;
            }
        }
    }
    out
}

/// `path`'s module name and the file that declares it (`dir.rs` or `dir/mod.rs` for
/// `dir/x.rs`, `main.rs` for a file directly in `src/`); `None` for `main.rs` itself.
fn declared_in(path: &Path) -> Option<(String, PathBuf)> {
    let dir = path.parent()?;
    let (name, holder) = if path.file_name()? == "mod.rs" {
        (dir.file_name()?, dir.parent()?)
    } else {
        (path.file_stem()?, dir)
    };
    let name = name.to_str()?.to_string();
    if holder.file_name()? == "src" {
        let main = holder.join("main.rs");
        return (path != main).then_some((name, main));
    }
    let parent = [holder.with_extension("rs"), holder.join("mod.rs")]
        .into_iter()
        .find(|p| p.exists())?;
    Some((name, parent))
}

#[test]
fn test_module_files_are_told_from_production_ones() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for test_only in [
        "ui/tracks/name_pill_tests.rs",
        "ui/tracks/central_panel_smoke_tests.rs",
        "ui/tracks/central_panel_smoke_tests/clip_selection_and_rename.rs",
        "docs_map_tests.rs",
    ] {
        assert!(is_test_module_file(&src.join(test_only)), "{test_only}");
    }
    for production in ["ui/tracks.rs", "ui/tracks/row.rs", "main.rs", "audio.rs"] {
        assert!(!is_test_module_file(&src.join(production)), "{production}");
    }
}

#[test]
fn production_lines_drop_test_items_and_keep_the_code_around_them() {
    let numbers = |s: &str| -> Vec<usize> { production_lines(s).iter().map(|l| l.0).collect() };
    // A declaration mid-file: both of its lines go, the code after stays.
    assert_eq!(numbers("a\n#[cfg(test)]\nmod t;\nb\n"), [1, 4]);
    // An inline block mid-file, with an inner `}` that is indented.
    let block = "a\n#[cfg(test)]\nmod t {\n    fn f() {\n    }\n}\nb\n";
    assert_eq!(numbers(block), [1, 7]);
    // A single test-only fn, with a multi-line signature.
    let func = "a\n#[cfg(test)]\nfn f(\n    x: u8,\n) -> u8 {\n    x\n}\nb\n";
    assert_eq!(numbers(func), [1, 8]);
    // A test-only use, a field and a const.
    assert_eq!(numbers("a\n#[cfg(test)]\nuse x::{a, b};\nb\n"), [1, 4]);
    assert_eq!(
        numbers("a\n    #[cfg(test)]\n    pub f: u8,\n    b\n"),
        [1, 4]
    );
    assert_eq!(numbers("#[cfg(test)]\nconst C: u8 = 1;\nb"), [3]);
    // Production code survives and keeps its text.
    assert_eq!(production_lines("x\ny"), [(1, "x"), (2, "y")]);
}

#[test]
fn a_module_is_test_only_when_its_cfg_requires_test() {
    for (attribute, test_only) in [
        ("#[cfg(test)]", true),
        ("#[cfg(all(test, windows))]", true),
        ("#[cfg(all(test, target_os = \"linux\"))]", true),
        ("#[cfg(all(windows, test))]", true),
        ("#[cfg(any(test, windows))]", false),
        ("#[cfg(windows)]", false),
        ("#[cfg(not(test))]", false),
    ] {
        let source = format!("{attribute}\nmod t {{\n    x\n}}\nb");
        let kept = if test_only { 1 } else { 5 };
        assert_eq!(production_lines(&source).len(), kept, "{attribute}");
    }
}

/// The number of fields of `struct name` in `source`: one per line indented four spaces that
/// reads `name:` or `pub(crate) name:` between the struct's opening and its closing `}`.
fn struct_field_count(source: &str, name: &str) -> Option<usize> {
    let open = format!("struct {name} {{");
    let mut lines = source
        .lines()
        .skip_while(|l| !l.trim_start().starts_with(&open));
    lines.next()?;
    let field = |l: &str| {
        let l = l.strip_prefix("    ")?;
        let l = l.strip_prefix("pub(crate) ").unwrap_or(l);
        let (ident, _) = l.split_once(':')?;
        (!ident.is_empty() && ident.chars().all(|c| c == '_' || c.is_ascii_alphanumeric()))
            .then_some(())
    };
    Some(
        lines
            .take_while(|l| *l != "}")
            .filter(|l| field(l).is_some())
            .count(),
    )
}

/// `SlimphonicApp`'s field count may not pass this: new state goes into an `app_state` group
/// (plans/20261030.Compartments.md, G1). 114 after the groups S1 to S4 and `UndoState`, plus
/// room for three, and one more each for `LinkState` (Ableton Link, `link`) and `StarterPack`.
const SLIMPHONIC_APP_MAX_FIELDS: usize = 119;

#[test]
fn slimphonic_app_stays_grouped() {
    let main = include_str!("main.rs");
    let n = struct_field_count(main, "SlimphonicApp").expect("SlimphonicApp is in main.rs");
    assert!(
        n <= SLIMPHONIC_APP_MAX_FIELDS,
        "SlimphonicApp has {n} fields (at most {SLIMPHONIC_APP_MAX_FIELDS}): put new state in \
         an `app_state` group or make a new one (src/app_state.rs)"
    );
}

#[test]
fn the_field_count_flags_a_planted_violation() {
    let planted = "struct App {\n    a: u8,\n    pub(crate) b: u8,\n    /// doc: no field\n    c:\n        u8,\n}\nstruct Other {\n    d: u8,\n}\n";
    assert_eq!(struct_field_count(planted, "App"), Some(3));
    assert_eq!(struct_field_count(planted, "Missing"), None);
}

/// The hard stop for a source file. Past 4,000 lines the ritual only warns (the managing
/// session schedules a split); code goes in its most logical place, never bent around a limit.
const MAX_FILE_LINES: usize = 7000;

/// Every `(path relative to src/, lines)` past the hard stop.
fn oversized(files: &[(String, usize)]) -> Vec<String> {
    files
        .iter()
        .filter(|(_, lines)| *lines > MAX_FILE_LINES)
        .map(|(path, lines)| format!("{path}: {lines} lines (hard stop {MAX_FILE_LINES})"))
        .collect()
}

#[test]
fn no_source_file_grows_past_7000_lines() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src.clone()];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let lines = std::fs::read_to_string(&path).unwrap().lines().count();
                let rel = rel_slash(&path, &src);
                files.push((rel, lines));
            }
        }
    }
    let over = oversized(&files);
    assert!(
        over.is_empty(),
        "stop and tell the managing session: these need a split into files of one concept each (src/ui/tracks/ is the pattern):\n{}",
        over.join("\n")
    );
}

#[test]
fn the_file_size_check_flags_a_planted_violation() {
    let files = [
        ("ui/new_panel.rs".to_string(), 7001),
        ("audio.rs".to_string(), 6999),
        ("audio/bus_routing_tests.rs".to_string(), 7000),
        ("ui/small.rs".to_string(), 10),
    ];
    let over = oversized(&files);
    assert_eq!(over.len(), 1, "{over:?}");
    assert!(over[0].starts_with("ui/new_panel.rs"));
}

#[test]
fn windows_check_known_names_only_existing_files() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let list = std::fs::read_to_string(root.join("scripts/windows-check-known.txt")).unwrap();
    for path in list
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        assert!(
            root.join(path).is_file(),
            "windows-check-known.txt names {path}, which is gone"
        );
    }
}

/// Undo comes with the control (`param_undo`'s `EditScope`): no window copies every value
/// before it draws and diffs after.
#[test]
fn no_caller_takes_a_param_snapshot() {
    fn walk(dir: &Path, needles: &[String; 2], hits: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, needles, hits);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !path.ends_with("source_audit.rs")
            {
                let source = std::fs::read_to_string(&path).unwrap();
                for (n, line) in source.lines().enumerate() {
                    if needles.iter().any(|needle| line.contains(needle)) {
                        hits.push(format!("{}:{}", path.display(), n + 1));
                    }
                }
            }
        }
    }
    let needles = [
        ["ParamUndo::", "snapshot"].concat(),
        ["observe_", "param_edits"].concat(),
    ];
    let mut hits = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &needles,
        &mut hits,
    );
    assert!(
        hits.is_empty(),
        "a value snapshot around a draw; open an EditScope instead: {hits:?}"
    );
}

/// The VST3 bundle's binary folder is a fact of `plugin_library::bundle_binary`; a second
/// copy of the literal would drift from the table.
#[test]
fn the_vst3_bundle_subdir_is_one_literal() {
    fn walk(dir: &Path, hits: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, hits);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !is_test_module_file(&path)
                && !path
                    .file_stem()
                    .is_some_and(|n| n.to_string_lossy().ends_with("tests"))
                && !path.ends_with("plugin_library.rs")
            {
                let source = std::fs::read_to_string(&path).unwrap();
                if production_lines(&source).iter().any(|(_, l)| {
                    !l.trim_start().starts_with("//") && l.contains("Contents/x86_64-linux")
                }) {
                    hits.push(path.display().to_string());
                }
            }
        }
    }
    let mut hits = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut hits,
    );
    assert!(
        hits.is_empty(),
        "Contents/x86_64-linux outside plugin_library.rs: {hits:?}"
    );
}

/// A boolean `SLIMPHONIC_*` switch is read through `env_switch`, so one value table holds
/// (`SLIMPHONIC_SMOKE=0` once read as a smoke run here and as none there). The variables that
/// carry a value are read where they are used.
#[test]
fn boolean_env_switches_are_read_through_env_switch() {
    const VALUES: [&str; 14] = [
        "DATA_DIR",
        "SMOKE_SECS",
        "BACKEND",
        "COST_LOG",
        "COST_LOG_READ",
        "PRESETS_OUT",
        "PRESETS_WAV",
        "BENCH_BASELINE",
        "BENCH_ONLY",
        "LIVE_CLAP",
        "LIVE_SOURCE",
        "PULSE_LIVE",
        "BENCH_PROFILE",
        "UPDATE_GOLDEN",
    ];
    fn walk(dir: &Path, hits: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, hits);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !is_test_module_file(&path)
                && !path
                    .file_stem()
                    .is_some_and(|n| n.to_string_lossy().ends_with("tests"))
                && !path.ends_with("env_switch.rs")
            {
                let source = std::fs::read_to_string(&path).unwrap();
                for (n, line) in production_lines(&source) {
                    let reads = ["var_os(\"SLIMPHONIC_", "var(\"SLIMPHONIC_"]
                        .iter()
                        .any(|needle| line.contains(needle));
                    let carries_a_value = VALUES
                        .iter()
                        .any(|name| line.contains(&format!("\"SLIMPHONIC_{name}\"")));
                    if reads && !carries_a_value && !line.trim_start().starts_with("//") {
                        hits.push(format!("{}:{n}", path.display()));
                    }
                }
            }
        }
    }
    let mut hits = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut hits,
    );
    assert!(
        hits.is_empty(),
        "boolean switches read by hand; use env_switch::read or read_off_by_default: {hits:?}"
    );
}

/// A bundled plugin's path is a fact of `plugin_library::bundled_clap`; a literal
/// `plugins/slimphonic_<x>/<file>.clap` anywhere else would miss the per-target folder.
#[test]
fn bundled_plugin_paths_go_through_one_function() {
    fn walk(dir: &Path, needles: &[String; 3], hits: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, needles, hits);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !path.ends_with("source_audit.rs")
            {
                let source = std::fs::read_to_string(&path).unwrap();
                for (n, line) in source.lines().enumerate() {
                    if line.contains(&needles[0]) && line.contains(".clap") {
                        hits.push(format!("{}:{}", path.display(), n + 1));
                    }
                }
                // The tree's `plugins/` folder joined by hand, whichever way the line breaks.
                let flat: String = source.split_whitespace().collect();
                if !path.ends_with("plugin_library.rs")
                    && needles[1..].iter().any(|n| flat.contains(n))
                {
                    hits.push(format!("{} (joins plugins/ itself)", path.display()));
                }
            }
        }
    }
    let needles = [
        ["plugins/", "slimphonic_"].concat(),
        ["CARGO_MANIFEST_DIR\"))", ".join(\"plugins\")"].concat(),
        ["resources_root()", ".join(\"plugins\")"].concat(),
    ];
    let mut hits = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &needles,
        &mut hits,
    );
    assert!(
        hits.is_empty(),
        "a bundled .clap path spelled out; use plugin_library::bundled_clap: {hits:?}"
    );
}

#[test]
fn every_bundled_plugin_is_committed_for_this_target() {
    // The test probe is not bundled, but its binary is committed too.
    let probe = [("slimphonic_test_probe", "test_probe.clap")];
    let committed = crate::plugin_library::BUNDLED
        .iter()
        .map(|plugin| (plugin.dir, plugin.file))
        .chain(probe);
    for (dir, file) in committed {
        let path = crate::plugin_library::bundled_clap(dir, file);
        assert!(path.is_file(), "{} is not committed", path.display());
    }
}

/// Every file with a `// WINDOWS:` marker is named in the handbook's marker section, so the
/// Windows session finds each stub from `docs/windows-port.md` alone.
#[test]
fn every_windows_marker_is_in_the_handbook() {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let handbook = std::fs::read_to_string(root.join("docs/windows-port.md")).unwrap();
    let section = handbook
        .split("## Every `// WINDOWS:` marker")
        .nth(1)
        .and_then(|rest| rest.split("\n## ").next())
        .expect("the handbook has a marker section");
    let marker = format!("// {}:", "WINDOWS");
    let src = root.join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    let mut found = 0;
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        if !text.lines().any(|l| l.trim_start().starts_with(&marker)) {
            continue;
        }
        found += 1;
        let rel = rel_slash(&file, &src);
        assert!(
            section.contains(&format!("`{rel}`")),
            "{rel} has a marker the handbook omits"
        );
    }
    // Only that the scan finds markers at all: stubs get finished, so the count falls.
    assert!(found >= 1, "the markers were found ({found})");
}

/// The files that may reach past `NativeGui` to a CLAP plugin's own main-thread half
/// (`as_clap_main_mut`, `with_clap_main_thread`), and why. A sandboxed plugin's half is no
/// `ClapMainThread`, so whatever goes this way never reaches it: what every plugin needs is a
/// `NativeGui` method (note names, the preset bar's state, value texts).
const CLAP_DOWNCAST_FILES: &[(&str, &str)] = &[
    ("plugin_gui.rs", "the downcast itself"),
    ("clap_host/main_thread.rs", "ClapMainThread's own answer"),
    (
        "plugin_host.rs",
        "the accessor the slot and the track share",
    ),
    ("effects.rs", "EffectSlot's accessor"),
    (
        "audio/track_handle.rs",
        "TrackHandle's accessor; the bundled Sampler's sample and slice table",
    ),
    (
        "plugin_sandbox/child.rs",
        "the child hosts the plugin in its process: a params rescan",
    ),
    (
        "app_tracks.rs",
        "an in-process params rescan; a child rescans its own",
    ),
    ("app_groovebox.rs", "bundled: the Drum Kit's pads"),
    ("app_project_io.rs", "bundled: the Drum Kit's unloaded pads"),
    ("ui/drumkit_ui.rs", "bundled: the Drum Kit's panel"),
    (
        "ui/drumkit_ui/sfz_export.rs",
        "bundled: the Drum Kit's pads, for Export",
    ),
    ("ui/groovebox_ui.rs", "bundled: the Groovebox's pads"),
    (
        "ui/effects_ui.rs",
        "bundled: the Drum Kit's missing pad files",
    ),
    (
        "app_plugin_host.rs",
        "dropped under the sandbox: indications, the mini curve",
    ),
    (
        "ui/widgets/mini_curve.rs",
        "dropped under the sandbox: the mini curve",
    ),
    (
        "ui/effects_ui/instrument_window.rs",
        "dropped under the sandbox: voice info",
    ),
    (
        "ui/effects_ui/effect_window.rs",
        "dropped under the sandbox: clap.undo",
    ),
    (
        "ui/effects_ui/instrument_window.rs",
        "dropped under the sandbox: clap.undo, the context menu",
    ),
    (
        "ui/effects_ui/instrument_panels.rs",
        "dropped under the sandbox: the context menu",
    ),
    ("soundfont.rs", "bundled: the SoundFont Player"),
    (
        "ui/effects_ui/generic_panel.rs",
        "dropped under the sandbox: the context menu",
    ),
];

/// Every production line of `files` (`(path relative to src/, text)`) that reaches past
/// `NativeGui` to `ClapMainThread` outside `CLAP_DOWNCAST_FILES`, as `path:line`.
fn clap_downcasts_outside_the_allowed(files: &[(String, String)]) -> Vec<String> {
    let needles = [
        ["as_clap", "_main_mut"].concat(),
        ["with_clap", "_main_thread"].concat(),
    ];
    let mut hits = Vec::new();
    for (path, source) in files {
        if CLAP_DOWNCAST_FILES
            .iter()
            .any(|(allowed, _)| allowed == path)
        {
            continue;
        }
        for (n, line) in production_lines(source) {
            let code = line.trim_start();
            if !code.starts_with("//") && needles.iter().any(|needle| code.contains(needle)) {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

/// Every `.rs` file under `src/` that is not a test module, as `(path relative to src/, text)`.
pub(crate) fn production_files() -> Vec<(String, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src.clone()];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") && !is_test_module_file(&path) {
                let rel = rel_slash(&path, &src);
                if !rel.contains("tests") {
                    files.push((rel, std::fs::read_to_string(&path).unwrap()));
                }
            }
        }
    }
    files
}

#[test]
fn clap_downcasts_stay_where_they_are_allowed() {
    let files = production_files();
    let hits = clap_downcasts_outside_the_allowed(&files);
    assert!(
        hits.is_empty(),
        "a sandboxed plugin's half is no ClapMainThread: add a NativeGui method instead (or, for \
         a bundled plugin's panel, a CLAP_DOWNCAST_FILES row): {hits:?}"
    );
    // A row whose file no longer reaches past the trait goes.
    let unlisted: Vec<(String, String)> = files
        .into_iter()
        .map(|(path, source)| (format!("{path} (listed)"), source))
        .collect();
    let reaching = clap_downcasts_outside_the_allowed(&unlisted);
    for (allowed, _) in CLAP_DOWNCAST_FILES {
        let listed = format!("{allowed} (listed):");
        assert!(
            reaching.iter().any(|hit| hit.starts_with(&listed)),
            "{allowed} no longer needs its CLAP_DOWNCAST_FILES row"
        );
    }
}

#[test]
fn the_clap_downcast_audit_flags_a_planted_call() {
    let planted = [
        "fn f(slot: &EffectSlot) {",
        "    // with_clap_main_thread in a comment is fine",
        &["    slot.with_clap", "_main_thread(|m| m.note_names());"].concat(),
        "}",
        "#[cfg(test)]",
        "mod tests {",
        &[
            "    fn g(gui: &mut dyn NativeGui) { gui.as_clap",
            "_main_mut(); }",
        ]
        .concat(),
        "}",
        &[
            "fn h(gui: &mut dyn NativeGui) { gui.as_clap",
            "_main_mut(); }",
        ]
        .concat(),
    ]
    .join("\n");
    let files = [
        ("ui/new_panel.rs".to_string(), planted.clone()),
        ("ui/drumkit_ui.rs".to_string(), planted),
    ];
    assert_eq!(
        clap_downcasts_outside_the_allowed(&files),
        ["ui/new_panel.rs:3", "ui/new_panel.rs:9"]
    );
}

/// Files that may spell a file-kind extension: `file_kind.rs` holds the MIDI and kit tables
/// (the audio one is `audio_decode::AUDIO_EXTENSIONS`, outside `src/`).
const FILE_KIND_HOMES: &[&str] = &["file_kind.rs"];

/// Every production line of `files` (`(path relative to src/, text)`) outside
/// `FILE_KIND_HOMES` that spells an audio or MIDI extension only those lists have, as
/// `path:line`. `"wav"`, `"flac"`, `"mp3"` and `"ogg"` are not looked for: export names its
/// encodings with them (`encoders.rs`, `export_pipeline.rs`, `ui/export_ui.rs`), and `"midi"`
/// is also a folder, a track kind and a signal name.
fn file_kind_extensions_outside_their_homes(files: &[(String, String)]) -> Vec<String> {
    let needles = ["aiff", "aif", "m4a", "aac", "mid"].map(|ext| format!("\"{ext}\""));
    let mut hits = Vec::new();
    for (path, source) in files {
        if FILE_KIND_HOMES.contains(&path.as_str()) {
            continue;
        }
        for (n, line) in production_lines(source) {
            let code = line.trim_start();
            if !code.starts_with("//") && needles.iter().any(|needle| code.contains(needle)) {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

#[test]
fn file_kind_extensions_are_listed_only_in_their_homes() {
    let files = production_files();
    let hits = file_kind_extensions_outside_their_homes(&files);
    assert!(
        hits.is_empty(),
        "ask FileKind::of or FileKind::extensions instead of listing extensions again: {hits:?}"
    );
}

#[test]
fn the_file_kind_audit_flags_a_planted_list() {
    let planted = [
        "fn f(ext: &str) -> bool {",
        "    // \"aiff\" in a comment is fine",
        "    matches!(ext, \"wav\" | \"aif\")",
        "}",
        "#[cfg(test)]",
        "mod tests {",
        "    const X: &str = \"m4a\";",
        "}",
        "fn g(ext: &str) -> bool { ext == \"mid\" }",
    ]
    .join("\n");
    let files = [
        ("ui/new_picker.rs".to_string(), planted.clone()),
        ("file_kind.rs".to_string(), planted),
    ];
    assert_eq!(
        file_kind_extensions_outside_their_homes(&files),
        ["ui/new_picker.rs:3", "ui/new_picker.rs:9"]
    );
}

/// Every production line outside `app_undo.rs` that reads the undo stack's length, as
/// `path:line`: the length stops moving once the history is full (50 steps).
fn undo_length_reads(files: &[(String, String)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (path, source) in files.iter().filter(|(path, _)| path != "app_undo.rs") {
        for (n, line) in production_lines(source) {
            if line.contains("undo_stack.len()") {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

#[test]
fn whether_a_step_was_made_is_asked_through_an_undo_mark() {
    let hits = undo_length_reads(&production_files());
    assert!(
        hits.is_empty(),
        "take app.undo_mark() and ask made_step_since or retract_to: {hits:?}"
    );
}

#[test]
fn the_undo_length_audit_flags_a_planted_read() {
    let planted = "fn f(app: &App) -> usize {\n    app.undo.undo_stack.len()\n}\n";
    let files = [
        ("ui/new_drop.rs".to_string(), planted.to_string()),
        ("app_undo.rs".to_string(), planted.to_string()),
    ];
    assert_eq!(undo_length_reads(&files), ["ui/new_drop.rs:2"]);
}

/// Every production line outside `platform/fs.rs` that canonicalizes through std, as
/// `path:line`: on Windows std's form keeps `\\?\` and so never equals `platform::fs`'s.
fn std_canonicalize_calls(files: &[(String, String)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (path, source) in files.iter().filter(|(path, _)| path != "platform/fs.rs") {
        for (n, line) in production_lines(source) {
            let code = line.split("//").next().unwrap_or("");
            let std_call = code.contains(".canonicalize()")
                || (code.contains("fs::canonicalize(")
                    && !code.contains("platform::fs::canonicalize("));
            if std_call {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

#[test]
fn every_canonical_path_comes_from_platform_fs() {
    let hits = std_canonicalize_calls(&production_files());
    assert!(
        hits.is_empty(),
        "use crate::platform::fs::canonicalize: {hits:?}"
    );
}

#[test]
fn the_canonicalize_audit_flags_a_planted_call() {
    let planted = "fn f(p: &Path) {\n    let a = p.canonicalize();\n    \
                   let b = std::fs::canonicalize(p);\n    \
                   let c = crate::platform::fs::canonicalize(p);\n}\n";
    let files = [
        ("ui/new_drop.rs".to_string(), planted.to_string()),
        ("platform/fs.rs".to_string(), planted.to_string()),
    ];
    assert_eq!(
        std_canonicalize_calls(&files),
        ["ui/new_drop.rs:2", "ui/new_drop.rs:3"]
    );
}

/// Every production line outside the WebView2 loader that names the runtime's registry key,
/// client DLL or entry point, or calls the loader `webview2-com` carries (any call would link
/// Microsoft's static library into the app), as `path:line`.
fn webview2_runtime_names(files: &[(String, String)]) -> Vec<String> {
    const NAMES: [&str; 7] = [
        "EdgeUpdate",
        "EmbeddedBrowserWebView",
        "CreateWebViewEnvironment",
        "CreateCoreWebView2EnvironmentWithOptions",
        "CreateCoreWebView2Environment(",
        "GetAvailableCoreWebView2BrowserVersionString",
        "CompareBrowserVersions",
    ];
    let mut hits = Vec::new();
    let others = files
        .iter()
        .filter(|(path, _)| path != "online_libraries/win/loader.rs");
    for (path, source) in others {
        for (n, line) in production_lines(source) {
            if NAMES.iter().any(|name| line.contains(name)) {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

#[test]
fn only_the_webview2_loader_names_the_runtimes_dll_and_registry_key() {
    let hits = webview2_runtime_names(&production_files());
    assert!(
        hits.is_empty(),
        "go through online_libraries/win/loader.rs: {hits:?}"
    );
    let planted = "fn f() {\n    load(\"EmbeddedBrowserWebView.dll\");\n}\n";
    let files = [
        ("ui/new_page.rs".to_string(), planted.to_string()),
        (
            "online_libraries/win/loader.rs".to_string(),
            planted.to_string(),
        ),
    ];
    assert_eq!(webview2_runtime_names(&files), ["ui/new_page.rs:2"]);
}

/// Of the WebView2 callbacks `source` makes: how many, and the text of each without a guard.
fn webview2_callbacks(source: &str) -> (usize, Vec<&str>) {
    let bodies = source.split("Handler::create(").skip(1).map(|rest| {
        let mut depth = 1;
        let end = rest.find(|c| {
            depth += i32::from(c == '(') - i32::from(c == ')');
            depth == 0
        });
        &rest[..end.unwrap_or(rest.len())]
    });
    let bodies: Vec<_> = bodies.collect();
    let bare = bodies.iter().filter(|body| !body.contains("guarded("));
    (bodies.len(), bare.copied().collect())
}

#[test]
fn every_webview2_callback_runs_under_the_guard() {
    let mut found = 0;
    for (path, source) in production_files() {
        if path.starts_with("online_libraries/win/") {
            let (count, bare) = webview2_callbacks(&source);
            assert!(bare.is_empty(), "{path}: wrap it in `guarded`: {bare:?}");
            found += count;
        }
    }
    assert!(found >= 7, "the callbacks were found ({found})");
    let planted = "AHandler::create(Box::new(|_| f())); guarded(1); BHandler::create(guarded(2));";
    assert_eq!(webview2_callbacks(planted), (2, vec!["Box::new(|_| f())"]));
}

/// The marker for a line that scales to a share of a plot's half height without being a
/// waveform's amplitude (a dB axis, a meter).
const NOT_A_WAVEFORM_HEIGHT: &str = "// not a waveform height:";

/// Whether `code` (one line, comment cut off) multiplies something by half a plot's height:
/// a `half_h*` / `half_height*` name beside a `*`, or `<rect>.height() * 0.5` /
/// `height() / 2.0` / `0.5 * <rect>.height()` with a `*` on the open side. Spaces are ignored,
/// so `a*half_h`, `half_h * a` and `rect.height() * 0.5 * peak` all count; a plain
/// `rect.height() * 0.5 - 1.0` (which defines the half height) and a division by it do not.
fn scales_by_half_a_height(code: &str) -> bool {
    let c: String = code.chars().filter(|ch| !ch.is_whitespace()).collect();
    let is_path = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '.';
    let bytes: Vec<char> = c.chars().collect();
    let starred = |before: usize, after: usize| {
        (before > 0 && bytes[before - 1] == '*') || bytes.get(after) == Some(&'*')
    };
    // The start of the dotted path that ends at `end` (exclusive).
    let path_start = |end: usize| {
        let mut at = end;
        while at > 0 && is_path(bytes[at - 1]) {
            at -= 1;
        }
        at
    };
    let find_all = |needle: &str| -> Vec<usize> {
        let n: Vec<char> = needle.chars().collect();
        (0..bytes.len().saturating_sub(n.len() - 1))
            .filter(|&i| bytes[i..i + n.len()] == n[..])
            .collect()
    };
    for at in find_all("half_h") {
        let mut end = at;
        while end < bytes.len() && is_path(bytes[end]) {
            end += 1;
        }
        if starred(path_start(at), end) {
            return true;
        }
    }
    for needle in ["height()*0.5", "height()/2.0", "height()*.5"] {
        for at in find_all(needle) {
            if starred(path_start(at), at + needle.chars().count()) {
                return true;
            }
        }
    }
    for at in find_all("0.5*") {
        let path = at + 4;
        let mut end = path;
        while end < bytes.len() && is_path(bytes[end]) {
            end += 1;
        }
        let tail: String = bytes[path..end].iter().collect();
        let call = bytes.get(end..end + 2) == Some(&['(', ')']);
        if tail.ends_with("height") && call && starred(at, end + 2) {
            return true;
        }
    }
    false
}

/// Every production line under `src/` that scales by half a plot's height (see
/// [`scales_by_half_a_height`]) without the waveform law, as `path:line`: a waveform's vertical
/// size comes from the one law in `crates/waveform_scale`, so a new painter cannot draw peaks
/// linearly. A line passes when it, or one of the three above, names `waveform_scale` or
/// applies a `law(..)` parameter, or carries the marker (a dB axis, a meter, a transfer curve).
fn half_height_scalings_without_the_law(files: &[(String, String)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (path, source) in files {
        let lines = production_lines(source);
        for (i, (n, line)) in lines.iter().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            if !scales_by_half_a_height(code) {
                continue;
            }
            let near = &lines[i.saturating_sub(3)..=i];
            let marked = near.iter().any(|(_, l)| l.contains(NOT_A_WAVEFORM_HEIGHT));
            let lawful = near.iter().any(|(_, l)| {
                let code = l.split("//").next().unwrap_or("");
                code.contains("waveform_scale") || code.contains("law(")
            });
            if !marked && !lawful {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

#[test]
fn every_waveform_height_goes_through_the_waveform_scale_crate() {
    let files = production_files();
    let hits = half_height_scalings_without_the_law(&files);
    assert!(
        hits.is_empty(),
        "a peak turned into a pixel height without `waveform_scale` (or mark a dB axis or meter \
         with `{NOT_A_WAVEFORM_HEIGHT} <why>`): {hits:?}"
    );
    for painter in ["ui/widgets/waveform.rs", "ui/tracks/lane_draw.rs"] {
        let source = &files.iter().find(|(p, _)| p == painter).unwrap().1;
        assert!(
            source.contains("waveform_scale::"),
            "{painter} paints waveforms and must apply the law"
        );
    }
}

#[test]
fn the_waveform_height_audit_flags_a_planted_linear_painter_and_honours_the_marker() {
    let planted = "fn paint() {\n    let y = mid_y - peak * half_h;\n}\n";
    let marked = "fn gain() {\n    // not a waveform height: a dB axis\n    let y = mid_y - db * half_h;\n}\n";
    let lawful = "fn paint() {\n    let y = mid_y - waveform_scale::height(peak) * half_h;\n}\n";
    let files = [
        ("ui/new_scope.rs".to_string(), planted.to_string()),
        ("ui/meter.rs".to_string(), marked.to_string()),
        ("ui/ok.rs".to_string(), lawful.to_string()),
        ("piano_roll.rs".to_string(), planted.to_string()),
    ];
    assert_eq!(
        half_height_scalings_without_the_law(&files),
        ["ui/new_scope.rs:2", "piano_roll.rs:2"]
    );
}

#[test]
fn the_waveform_height_audit_flags_every_spelling_of_half_a_height() {
    for planted in [
        "let y = mid - half_h * peak;",
        "let y = mid - peak * half_height;",
        "let y = mid - peak*half_h;",
        "let y = mid - self.half_height * peak;",
        "let y = mid - rect.height() * 0.5 * peak;",
        "let y = mid - peak * rect.height() * 0.5;",
        "let y = mid - rect.height() / 2.0 * peak;",
        "let y = mid - peak * plot.height() / 2.0;",
        "let y = mid - 0.5 * rect.height() * peak;",
        "let y = mid - peak * 0.5 * rect.height();",
    ] {
        let files = [(
            "ui/x.rs".to_string(),
            format!("fn f() {{\n    {planted}\n}}\n"),
        )];
        assert_eq!(
            half_height_scalings_without_the_law(&files),
            ["ui/x.rs:2"],
            "{planted}"
        );
    }
}

#[test]
fn the_waveform_height_audit_lets_a_half_height_be_defined_divided_or_marked_per_line() {
    for fine in [
        "let half_h = rect.height() * 0.5 - 1.0;",
        "let n = (rect.center().y - y) / (rect.height() * 0.5);",
        "let share = (mid - y) / half_h;",
        "let y = peak * rect.height();",
        "let y = mid - waveform_scale::height(peak) * half_height;",
        "let y = mid - law(peak) * half_h;",
        "let y = mid - db * half_h; // not a waveform height: a dB axis",
    ] {
        let files = [(
            "ui/x.rs".to_string(),
            format!("fn f() {{\n    {fine}\n}}\n"),
        )];
        assert!(
            half_height_scalings_without_the_law(&files).is_empty(),
            "{fine}"
        );
    }
    // The marker covers the next three lines only, and only its own line's neighbours.
    let far = "fn f() {\n    // not a waveform height: x\n    a;\n    b;\n    c;\n    let y = peak * half_h;\n}\n";
    let files = [("ui/x.rs".to_string(), far.to_string())];
    assert_eq!(half_height_scalings_without_the_law(&files), ["ui/x.rs:6"]);
}

/// The marker that lets a line of the piano roll do `ROW_H` arithmetic outside `pitch_axis.rs`.
const NOT_A_ROW_POSITION: &str = "// not a row position:";

/// Whether `line` is a `use` declaration (any visibility).
fn is_use_line(line: &str) -> bool {
    let t = line.trim_start();
    let t = t.strip_prefix("pub(crate) ").unwrap_or(t);
    let t = t.strip_prefix("pub(super) ").unwrap_or(t);
    let t = t.strip_prefix("pub ").unwrap_or(t);
    t.starts_with("use ")
}

/// Whether `code` names the identifier `word` (not as part of a longer one).
fn names_identifier(code: &str, word: &str) -> bool {
    code.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|token| token == word)
}

/// Every production line of the piano roll (`piano_roll.rs`, `piano_roll/`) outside
/// `piano_roll/pitch_axis.rs` that names `ROW_H`, as `path:line`: where a pitch sits in the grid
/// is the pitch axis's to say (`span`, `row_of`, `pitch_at_row`), so a second reading of the row
/// height cannot grow beside it. A `use` line passes, and a line (or one of the three above)
/// carrying the marker.
fn row_height_outside_the_axis(files: &[(String, String)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (path, source) in files {
        let in_roll = path == "piano_roll.rs" || path.starts_with("piano_roll/");
        if !in_roll || path == "piano_roll/pitch_axis.rs" {
            continue;
        }
        let lines = production_lines(source);
        for (i, (n, line)) in lines.iter().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            if is_use_line(code) || !names_identifier(code, "ROW_H") {
                continue;
            }
            let near = &lines[i.saturating_sub(3)..=i];
            if !near.iter().any(|(_, l)| l.contains(NOT_A_ROW_POSITION)) {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

#[test]
fn the_piano_rolls_row_height_is_read_only_by_the_pitch_axis() {
    let hits = row_height_outside_the_axis(&production_files());
    assert!(
        hits.is_empty(),
        "row arithmetic outside `piano_roll/pitch_axis.rs` (ask `PitchAxis::span` / `row_of` / \
         `pitch_at_y`, or mark a line that is no row position with `{NOT_A_ROW_POSITION} <why>`): \
         {hits:?}"
    );
}

#[test]
fn the_row_height_audit_flags_a_planted_use_and_honours_the_marker() {
    let planted = "fn f() {\n    let y = top + row as f32 * ROW_H;\n}\n";
    let marked = "fn f() {\n    // not a row position: a gap\n    let y = gap + ROW_H;\n}\n";
    let imported = "use pitch_axis::ROW_H;\nfn f() {}\n";
    let files = [
        ("piano_roll.rs".to_string(), planted.to_string()),
        ("piano_roll/edit_ops.rs".to_string(), marked.to_string()),
        (
            "piano_roll/played_view.rs".to_string(),
            imported.to_string(),
        ),
        ("piano_roll/pitch_axis.rs".to_string(), planted.to_string()),
        ("ui/other.rs".to_string(), planted.to_string()),
        ("piano_roll/new.rs".to_string(), planted.to_string()),
    ];
    assert_eq!(
        row_height_outside_the_axis(&files),
        ["piano_roll.rs:2", "piano_roll/new.rs:2"]
    );
}

/// The marker for a line that reads a scale's intervals without doing scale maths.
const NOT_SCALE_MATHS: &str = "// not scale maths:";

/// Every production line under `src/` outside `computer_keyboard.rs` that reads
/// `.intervals()` (a `KeyboardScale`'s semitones), as `path:line`: which notes a scale holds,
/// its mask and its steps are `crates/scale_steps`'s, built by `KeyboardScale::steps`, so a new
/// copy of scale maths cannot grow beside it. A line (or one of the three above) carrying the
/// marker passes (a scale picker listing interval names, say).
fn scale_intervals_read_outside_the_helper(files: &[(String, String)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (path, source) in files.iter().filter(|(p, _)| p != "computer_keyboard.rs") {
        let lines = production_lines(source);
        for (i, (n, line)) in lines.iter().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            if !code.contains(".intervals()") {
                continue;
            }
            let near = &lines[i.saturating_sub(3)..=i];
            if !near.iter().any(|(_, l)| l.contains(NOT_SCALE_MATHS)) {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

#[test]
fn a_scales_intervals_are_read_only_by_the_scale_steps_builder() {
    let hits = scale_intervals_read_outside_the_helper(&production_files());
    assert!(
        hits.is_empty(),
        "scale maths outside `scale_steps` (build `KeyboardScale::steps(root)` and ask it, or mark \
         a line that is no scale maths with `{NOT_SCALE_MATHS} <why>`): {hits:?}"
    );
}

#[test]
fn the_scale_intervals_audit_flags_a_planted_read_and_honours_the_marker() {
    let planted = "fn f(s: Scale) -> bool {\n    s.intervals().contains(&7)\n}\n";
    let marked = "fn f(s: Scale) {\n    // not scale maths: the picker's interval names\n    let n = s.intervals();\n}\n";
    let files = [
        ("ui/new_roll.rs".to_string(), planted.to_string()),
        ("ui/picker.rs".to_string(), marked.to_string()),
        ("computer_keyboard.rs".to_string(), planted.to_string()),
    ];
    assert_eq!(
        scale_intervals_read_outside_the_helper(&files),
        ["ui/new_roll.rs:2"]
    );
}

/// The marker for a line that names a piano's key colours without drawing a piano.
const NOT_A_DRAWN_PIANO: &str = "// not a drawn piano:";

/// Every production line under `src/` outside `ui/widgets/piano_keys.rs` that decides how a
/// drawn piano looks on its own, as `path:line`: `WHITE_KEY`, `BLACK_KEY` or `is_black_key`
/// named in code (a `use` line passes), or `extreme_bg_color` and `faint_bg_color` within four
/// lines of each other and of a `black` name (a row shaded by key colour). A piano's key colours
/// and row shades are `key_colours` / `row_background`'s, so a look change lands on every painter.
fn piano_looks_outside_their_home(files: &[(String, String)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (path, source) in files {
        if path == "ui/widgets/piano_keys.rs" {
            continue;
        }
        let lines = production_lines(source);
        let code_of = |i: usize| lines[i].1.split("//").next().unwrap_or("");
        for (i, (n, _)) in lines.iter().enumerate() {
            let code = code_of(i);
            if is_use_line(code) {
                continue;
            }
            let window = i.saturating_sub(4)..(i + 5).min(lines.len());
            let names = |word: &str| window.clone().any(|j| names_identifier(code_of(j), word));
            let black_named = window.clone().any(|j| {
                code_of(j)
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .any(|t| t.to_lowercase().contains("black"))
            });
            let own_key = ["WHITE_KEY", "BLACK_KEY", "is_black_key"]
                .iter()
                .any(|w| names_identifier(code, w));
            let own_shade = names_identifier(code, "extreme_bg_color")
                && names("faint_bg_color")
                && black_named;
            let near = &lines[i.saturating_sub(3)..=i];
            if (own_key || own_shade) && !near.iter().any(|(_, l)| l.contains(NOT_A_DRAWN_PIANO)) {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

#[test]
fn a_pianos_key_colours_and_row_shades_come_from_the_piano_keys_widget_only() {
    let hits = piano_looks_outside_their_home(&production_files());
    assert!(
        hits.is_empty(),
        "a piano's look decided outside `ui/widgets/piano_keys.rs` (ask `key_colours` / \
         `row_background`, or mark a line that draws no piano with `{NOT_A_DRAWN_PIANO} <why>`): \
         {hits:?}"
    );
}

#[test]
fn the_piano_look_audit_flags_a_planted_painter_and_honours_the_marker() {
    let key = "fn f() {\n    let c = if black { BLACK_KEY } else { WHITE_KEY };\n}\n";
    let shade = "fn f(v: &Visuals) {\n    let black = is_dark(n);\n    let c = if black {\n        v.extreme_bg_color\n    } else {\n        v.faint_bg_color\n    };\n}\n";
    let by_call = "fn f() {\n    let b = is_black_key(n);\n}\n";
    let marked =
        "fn f() {\n    // not a drawn piano: a pitch-class test\n    let b = is_black_key(n);\n}\n";
    let unrelated = "fn f(v: &Visuals) {\n    let a = v.extreme_bg_color;\n}\nconst WHITE_KEYS_LABEL: &str = \"x\";\nuse crate::ui::widgets::{is_black_key, WHITE_KEY};\n";
    let files = [
        ("a.rs".to_string(), key.to_string()),
        ("b.rs".to_string(), shade.to_string()),
        ("c.rs".to_string(), by_call.to_string()),
        ("d.rs".to_string(), marked.to_string()),
        ("e.rs".to_string(), unrelated.to_string()),
        ("ui/widgets/piano_keys.rs".to_string(), key.to_string()),
    ];
    assert_eq!(
        piano_looks_outside_their_home(&files),
        ["a.rs:2", "b.rs:4", "c.rs:2"]
    );
}

/// The directories and files whose code the audio thread (or a capture thread feeding it) runs.
const REALTIME_PATHS: [&str; 5] = [
    "audio.rs",
    "audio/",
    "audio_input/",
    "audio_backend/",
    "published.rs",
];

/// Every production line in [`REALTIME_PATHS`] that calls a bare `.try_lock()`, as `path:line`:
/// a poisoned `std` mutex answers every later `try_lock()` with an error, so a caught panic
/// would silence that block's work for good. `lock::LockIgnorePoison::try_lock_ignore_poison`
/// (or `AudioMutex`) lets it through.
fn bare_try_locks_on_realtime_paths(files: &[(String, String)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (path, source) in files
        .iter()
        .filter(|(path, _)| REALTIME_PATHS.iter().any(|p| path.starts_with(p)))
    {
        for (n, line) in production_lines(source) {
            if line
                .split("//")
                .next()
                .unwrap_or("")
                .contains(".try_lock()")
            {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

#[test]
fn the_realtime_paths_take_no_bare_try_lock() {
    let hits = bare_try_locks_on_realtime_paths(&production_files());
    assert!(
        hits.is_empty(),
        "use `lock::LockIgnorePoison::try_lock_ignore_poison` (or `AudioMutex`): {hits:?}"
    );
}

#[test]
fn the_try_lock_audit_flags_a_planted_bare_call_on_a_realtime_path_only() {
    let planted =
        "fn f(m: &M) {\n    if let Ok(g) = m.try_lock() {}\n    m.try_lock_ignore_poison();\n}\n";
    let files = [
        ("audio_input/new_meter.rs".to_string(), planted.to_string()),
        ("app_online_libraries.rs".to_string(), planted.to_string()),
    ];
    assert_eq!(
        bare_try_locks_on_realtime_paths(&files),
        ["audio_input/new_meter.rs:2"]
    );
}

/// Every production line of the Drum Kit's or Groovebox's panel that indexes `controls[..]` by
/// a pad, as `path:line`: only pads 1 to 16 have parameters, so a pad past 16 would read another
/// pad's, the bus's or nothing (an out-of-bounds panic from pad 53 on).
fn pad_indexed_controls(files: &[(String, String)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (path, source) in files
        .iter()
        .filter(|(path, _)| path == "ui/drumkit_ui.rs" || path == "ui/groovebox_ui.rs")
    {
        for (n, line) in production_lines(source) {
            let by_pad = line.contains("SLOTS_PER_PAD") || line.contains("MODE_BASE_ID +");
            if line.contains("controls[") && by_pad {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

#[test]
fn a_pads_parameter_is_reached_through_pad_control() {
    let hits = pad_indexed_controls(&production_files());
    assert!(
        hits.is_empty(),
        "use drumkit_ui::pad_control or pad_mode_control, which are None past pad 16: {hits:?}"
    );
}

#[test]
fn the_pad_control_audit_flags_a_planted_index() {
    let planted = "fn f(h: &H, pad: usize) {\n    h.controls[pad * SLOTS_PER_PAD + 3];\n}\n";
    let files = [("ui/drumkit_ui.rs".to_string(), planted.to_string())];
    assert_eq!(pad_indexed_controls(&files), ["ui/drumkit_ui.rs:2"]);
}

/// The egui context lock is not re-entrant: `ctx.memory(|m| ..)`, `.data_mut(..)`, `.input(..)`
/// and their siblings hold it while the closure runs, so a call that takes the context again
/// inside (`ui.ctx()`, `ctx.viewport_id()`, `ui.id()`, a helper handed `ui.ctx()`) deadlocks once
/// a writer waits between the two reads. Compute it before the closure. Single-line closures
/// only: the first `.memory(|x|` ... call's own parentheses are scanned.
fn context_call_inside_a_lock_closure(line: &str) -> Option<&'static str> {
    const OPENERS: [&str; 6] = [
        ".memory(|",
        ".memory_mut(|",
        ".data(|",
        ".data_mut(|",
        ".input(|",
        ".input_mut(|",
    ];
    const FORBIDDEN: [&str; 6] = [
        "ui.ctx()",
        "ctx.",
        "ui.id()",
        "ui.next_auto_id()",
        "bar_key(",
        "ui.",
    ];
    for opener in OPENERS {
        let mut from = 0;
        while let Some(at) = line[from..].find(opener) {
            let start = from + at + opener.len();
            from = start;
            let Some(params_end) = line[start..].find('|') else {
                continue;
            };
            let body_start = start + params_end + 1;
            let mut depth = 1;
            let mut body_end = line.len();
            for (i, c) in line[body_start..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            body_end = body_start + i;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let body = &line[body_start..body_end];
            if let Some(hit) = FORBIDDEN.iter().find(|f| {
                body.match_indices(**f).any(|(i, _)| {
                    // `ctx.` and `ui.` as a receiver, not the tail of another name.
                    !body[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_')
                })
            }) {
                return Some(hit);
            }
        }
    }
    None
}

#[test]
fn no_closure_holding_the_egui_context_lock_takes_the_context_again() {
    fn walk(dir: &Path, hits: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, hits);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !is_test_module_file(&path)
                && !path
                    .file_stem()
                    .is_some_and(|n| n.to_string_lossy().ends_with("tests"))
            {
                let source = std::fs::read_to_string(&path).unwrap();
                for (n, line) in production_lines(&source) {
                    if !line.trim_start().starts_with("//") {
                        if let Some(call) = context_call_inside_a_lock_closure(line) {
                            hits.push(format!("{}:{n}: `{call}`", path.display()));
                        }
                    }
                }
            }
        }
    }
    let mut hits = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut hits,
    );
    assert!(
        hits.is_empty(),
        "a context call inside a memory/data/input closure (hoist it above the closure):\n{}",
        hits.join("\n")
    );
}

#[test]
fn the_context_lock_audit_flags_the_deadlock_shape_and_only_it() {
    let flagged = context_call_inside_a_lock_closure;
    // The defect that deadlocked the app, and its siblings.
    assert!(flagged("let s = ui.memory(|m| m.data.get_temp::<Id>(bar_key(ui.ctx())));").is_some());
    assert!(flagged("ctx.memory_mut(|m| m.data.insert_temp(ctx.viewport_id(), 1));").is_some());
    assert!(flagged("let t = ctx.input(|i| i.time + ui.id().value() as f64);").is_some());
    // Hoisted, or a closure that only reads its own argument.
    assert!(flagged("let s = ui.memory(|m| m.data.get_temp::<Id>(key));").is_none());
    assert!(flagged("let f = ctx.input(|i| i.focused) || gui.has_input_focus();").is_none());
    assert!(flagged("ui.memory_mut(|m| m.data.insert_temp(dir_id, dir));").is_none());
    // A call after the closure has ended is outside the lock.
    assert!(flagged("let a = ui.memory(|m| m.focused()).then(|| ui.ctx().clone());").is_none());
}

/// The places a thread is started: the lines naming `thread::spawn`, a `thread::Builder` or a
/// scope's `spawn`, each without the `inherit_test_root` or the `no settings on this thread`
/// marker in the three lines above to the twelve below it.
fn spawns_without_the_test_root(files: &[(String, String)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (path, source) in files {
        let lines: Vec<&str> = source.lines().collect();
        for (number, line) in production_lines(source) {
            let code = line.split("//").next().unwrap_or("");
            let starts_thread = code.contains("thread::spawn(")
                || code.contains("thread::Builder::new")
                || code.contains("scope.spawn(")
                || code.contains("s.spawn(");
            if !starts_thread {
                continue;
            }
            let from = number.saturating_sub(4);
            let to = (number + 12).min(lines.len());
            let marked = lines[from..to].iter().any(|l| {
                l.contains("inherit_test_root") || l.contains("// no settings on this thread:")
            });
            if !marked {
                hits.push(format!("{path}:{number}"));
            }
        }
    }
    hits
}

#[test]
fn every_spawned_thread_inherits_the_test_settings_root() {
    let hits = spawns_without_the_test_root(&production_files());
    assert!(
        hits.is_empty(),
        "a thread that can reach settings_dir()/state_dir()/data_dir() applies \
         settings::inherit_test_root() (taken before the spawn) first; one that cannot says \
         `// no settings on this thread: <why>`: {hits:?}"
    );
}

#[test]
fn the_spawn_audit_flags_an_unmarked_spawn_and_only_that() {
    let files = [(
        "x.rs".to_string(),
        [
            "fn a() { std::thread::spawn(|| work()); }",
            "// padding",
            "// padding",
            "// padding",
            "// padding",
            "// padding",
            "// padding",
            "// padding",
            "// padding",
            "// padding",
            "// padding",
            "// padding",
            "// padding",
            "// padding",
            "// padding",
            "fn b() {",
            "    // no settings on this thread: pure DSP",
            "    std::thread::spawn(|| work());",
            "}",
            "fn c() {",
            "    let root = settings::inherit_test_root();",
            "    std::thread::Builder::new().spawn(move || { root.apply(); });",
            "}",
            "#[cfg(test)]",
            "mod tests {",
            "    fn d() { std::thread::spawn(|| work()); }",
            "}",
        ]
        .join("\n"),
    )];
    assert_eq!(spawns_without_the_test_root(&files), ["x.rs:1"]);
}

/// Link's own headers that carry no licence text upstream (the tag's files, unmodified).
const LINK_HEADERS_WITHOUT_LICENCE_TEXT: [&str; 2] = [
    "include/ableton/util/Log.hpp",
    "include/ableton/link_audio/NetworkMetrics.hpp",
];

#[test]
fn vendored_link_and_asio_keep_their_licences() {
    fn headers(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                headers(&path, out);
            } else if path.extension().is_some_and(|e| e == "hpp" || e == "ipp") {
                out.push(path);
            }
        }
    }
    fn first_lines(path: &Path) -> String {
        use std::io::BufRead;
        let file = std::fs::File::open(path).unwrap();
        std::io::BufReader::new(file)
            .lines()
            .take(40)
            .map_while(Result::ok)
            .collect::<Vec<_>>()
            .join("\n")
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("third_party/ableton_link");
    for file in ["LICENSE.md", "GNU-GPL-v2.0.md", "asio/LICENSE_1_0.txt"] {
        assert!(root.join(file).is_file(), "{file} is missing");
    }
    let notice = std::fs::read_to_string(root.join("NOTICE")).unwrap();
    for phrase in [
        "GPL-2.0-or-later",
        "GPL-3.0-or-later",
        "Boost Software License",
    ] {
        assert!(notice.contains(phrase), "NOTICE no longer names {phrase}");
    }
    let mut link = Vec::new();
    headers(&root.join("include"), &mut link);
    let mut asio = Vec::new();
    headers(&root.join("asio/include"), &mut asio);
    assert!(
        link.len() > 50 && asio.len() > 300,
        "the vendored headers are gone"
    );
    let mut bad = Vec::new();
    for path in &link {
        let rel = rel_slash(path, &root);
        if !LINK_HEADERS_WITHOUT_LICENCE_TEXT.contains(&rel.as_str())
            && !first_lines(path).contains("either version 2 of the License")
        {
            bad.push(rel);
        }
    }
    for path in &asio {
        if !first_lines(path).contains("Boost Software License, Version 1.0") {
            bad.push(rel_slash(path, &root));
        }
    }
    assert!(
        bad.is_empty(),
        "vendored files lost their licence header (restore them unmodified, see third_party/ableton_link/README.md):\n{}",
        bad.join("\n")
    );
}

/// The marker for a line of the piano roll that reads the clip's raw notes on purpose.
const READS_EVERY_NOTE: &str = "// reads every note:";

/// Every production line of the piano roll (`piano_roll.rs`, `piano_roll/`) that walks a list
/// named `notes` (`notes.iter()`, `.iter_mut()`, `.retain(`, `.drain(`, `for .. in notes`, or an
/// `.iter()` chained on a line that ends in `notes`), as `path:line`. On the Scale tab a note
/// outside the scale is locked: every path that picks notes without the selection asks
/// `lock::editable_notes`, so a walk of the raw list is either a painter, a lookup of a note by
/// an id or the selection already picked (`.id ==`, `selected.contains(` on the line or the two after pass; the selection is clean by rule 1) or carries the marker, within three lines
/// above or on the line, saying why. What can slip past: a list under another name (a clone,
/// `ordered`, a function parameter called `all`), a chain broken over more lines than the
/// `.iter()` rule reads, and `.iter()` on a note list that is not named `notes`; the tests of
/// each picking path (`lock_tests.rs`) are the other half.
fn raw_note_walks_without_a_reason(files: &[(String, String)]) -> Vec<String> {
    let walks = [
        "notes.iter()",
        "notes.iter_mut()",
        "notes.retain(",
        "notes.drain(",
        "notes.into_iter()",
    ];
    let mut hits = Vec::new();
    for (path, source) in files {
        if path != "piano_roll.rs" && !path.starts_with("piano_roll/") {
            continue;
        }
        let lines = production_lines(source);
        for (i, (n, line)) in lines.iter().enumerate() {
            let code = line.split("//").next().unwrap_or("").trim();
            let chained = (code.starts_with(".iter()") || code.starts_with(".iter_mut()"))
                && i > 0
                && lines[i - 1]
                    .1
                    .split("//")
                    .next()
                    .unwrap_or("")
                    .trim()
                    .ends_with("notes");
            let for_in = code.starts_with("for ")
                && [
                    "in notes ",
                    "in &notes ",
                    "in &mut notes ",
                    "in notes.",
                    "in &**notes ",
                ]
                .iter()
                .any(|p| code.contains(p));
            let keyed = |text: &str| {
                text.contains(".id ==")
                    || text.contains("selected.contains(")
                    || text.contains("selected_notes.contains(")
            };
            let next_two = lines[i..lines.len().min(i + 3)].iter();
            let walks_notes = walks.iter().any(|w| {
                code.match_indices(w)
                    .any(|(at, _)| !code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
            });
            if !(walks_notes || chained || for_in) || next_two.into_iter().any(|(_, l)| keyed(l)) {
                continue;
            }
            let near = &lines[i.saturating_sub(3)..=i];
            if !near.iter().any(|(_, l)| l.contains(READS_EVERY_NOTE)) {
                hits.push(format!("{path}:{n}"));
            }
        }
    }
    hits
}

#[test]
fn the_piano_rolls_picking_paths_never_walk_the_raw_note_list() {
    let hits = raw_note_walks_without_a_reason(&production_files());
    assert!(
        hits.is_empty(),
        "a walk of the clip's raw notes in the piano roll: pick through \
         `lock::editable_notes` (a locked note on the Scale tab must never be reached), or mark \
         a painter or a selection-keyed edit with `{READS_EVERY_NOTE} <why>`: {hits:?}"
    );
}

#[test]
fn the_raw_note_walk_audit_flags_a_planted_walk_and_honours_the_marker() {
    let planted = "fn f() {\n    let hit = notes.iter().position(|n| n.note == 60);\n}\n";
    let chained = "fn f() {\n    let hit = notes\n        .iter()\n        .count();\n}\n";
    let by_id = "fn f() {\n    let n = notes.iter().find(|n| n.id == id);\n}\n";
    let marked = "fn f() {\n    // reads every note: a painter\n    for n in notes.iter() {}\n}\n";
    let files = [
        ("piano_roll.rs".to_string(), planted.to_string()),
        ("piano_roll/new.rs".to_string(), chained.to_string()),
        ("piano_roll/by_id.rs".to_string(), by_id.to_string()),
        ("piano_roll/marked.rs".to_string(), marked.to_string()),
        ("ui/elsewhere.rs".to_string(), planted.to_string()),
    ];
    assert_eq!(
        raw_note_walks_without_a_reason(&files),
        ["piano_roll.rs:2", "piano_roll/new.rs:3"]
    );
}
