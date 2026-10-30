//! Test-only: the Map tables in the docs name every source file and only real ones.
//!
//! A "Map table" is a markdown table whose header starts `| File |`, `| Crate |` or
//! `| Plugin |` in `docs/code-map.md`, `docs/session-model.md`, `docs/plugin-hosting.md`,
//! `crates/CLAUDE.md`, `plugins/CLAUDE.md` or any `src/**/CLAUDE.md`. A row names one thing in
//! its first column, in backticks; a leading `src/` is dropped, then the path is looked up under
//! `src/` and, failing that, under the repository root (`crates/..`, `catalog/..`).
//! `code-map.md`'s "Directory" table is not read: a directory row covers no file, only the
//! `.rs` rows count. Every `.rs` under `src/` needs a row somewhere, `main.rs` included; nothing
//! is exempt. Every directory under `crates/` and `plugins/` needs its `dir/` row too.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn collect(dir: &Path, name_is: &dyn Fn(&str) -> bool, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, name_is, out);
        } else if name_is(&entry.file_name().to_string_lossy()) {
            out.push(path);
        }
    }
}

/// The documents whose Map tables are read.
fn map_documents() -> Vec<PathBuf> {
    let root = root();
    let mut docs = vec![
        root.join("docs/code-map.md"),
        root.join("docs/session-model.md"),
        root.join("docs/plugin-hosting.md"),
        root.join("crates/CLAUDE.md"),
        root.join("plugins/CLAUDE.md"),
    ];
    collect(&root.join("src"), &|n| n == "CLAUDE.md", &mut docs);
    docs
}

/// Every first-column name in a Map table of `text`.
fn row_names(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_map = false;
    for line in text.lines() {
        if !line.starts_with('|') {
            in_map = false;
            continue;
        }
        let first = line
            .trim_start_matches('|')
            .split('|')
            .next()
            .unwrap_or("")
            .trim();
        if matches!(first, "File" | "Crate" | "Plugin") {
            in_map = true;
        } else if in_map && first.len() > 2 && first.starts_with('`') && first.ends_with('`') {
            let inner = &first[1..first.len() - 1];
            if !inner.contains('`') && !inner.contains(' ') {
                names.push(inner.trim_start_matches("src/").to_string());
            }
        }
    }
    names
}

fn all_rows() -> BTreeSet<(String, String)> {
    let root = root();
    let mut rows = BTreeSet::new();
    for doc in map_documents() {
        let text = std::fs::read_to_string(&doc).expect("a Map document is readable");
        let shown = doc.strip_prefix(&root).unwrap().display().to_string();
        for name in row_names(&text) {
            rows.insert((name, shown.clone()));
        }
    }
    rows
}

#[test]
fn the_map_tables_name_every_source_file_and_only_real_ones() {
    let root = root();
    let rows = all_rows();
    let named: BTreeSet<&str> = rows.iter().map(|(n, _)| n.as_str()).collect();

    let mut sources = Vec::new();
    collect(&root.join("src"), &|n| n.ends_with(".rs"), &mut sources);
    let unnamed: Vec<String> = sources
        .iter()
        .map(|p| {
            p.strip_prefix(root.join("src"))
                .unwrap()
                .display()
                .to_string()
        })
        .filter(|rel| !named.contains(rel.as_str()))
        .collect();
    assert!(
        unnamed.is_empty(),
        "source files with no Map row (add one to the area document `docs/code-map.md` names): {unnamed:#?}"
    );

    let missing: Vec<String> = rows
        .iter()
        .filter(|(name, _)| !root.join("src").join(name).exists() && !root.join(name).exists())
        .map(|(name, doc)| format!("{name} (row in {doc})"))
        .collect();
    assert!(
        missing.is_empty(),
        "Map rows naming a file that does not exist: {missing:#?}"
    );
}

#[test]
fn every_crate_and_plugin_directory_has_a_row() {
    let root = root();
    let rows = all_rows();
    let named: BTreeSet<&str> = rows.iter().map(|(n, _)| n.as_str()).collect();
    let mut unnamed = Vec::new();
    for parent in ["crates", "plugins"] {
        for entry in std::fs::read_dir(root.join(parent)).unwrap().flatten() {
            if entry.path().is_dir() {
                let row = format!("{parent}/{}/", entry.file_name().to_string_lossy());
                if !named.contains(row.as_str()) {
                    unnamed.push(row);
                }
            }
        }
    }
    assert!(
        unnamed.is_empty(),
        "directories with no row in their CLAUDE.md: {unnamed:#?}"
    );
}
