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

/// Problems in a `StyleGuideAndTips.md`-style index: each row `| N | title | `path` |` must name
/// a file (`read` gives its text, `None` when absent) holding a `## N.` or `### N.` heading.
/// Section 9 is exempt by name: it was folded into the "Established conventions" of `CLAUDE.md`
/// and has no heading of its own.
fn style_guide_problems(index: &str, read: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let mut problems = Vec::new();
    for line in index.lines().filter(|l| l.starts_with('|')) {
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        let (Some(number), Some(path)) = (cells.first(), cells.last()) else {
            continue;
        };
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if *number == "9" {
            continue;
        }
        let path = path.trim_matches('`');
        let Some(text) = read(path) else {
            problems.push(format!("section {number}: `{path}` does not exist"));
            continue;
        };
        let has_heading = text.lines().any(|l| {
            let hashes = l.bytes().take_while(|&b| b == b'#').count();
            (2..=3).contains(&hashes)
                && l[hashes..]
                    .strip_prefix(' ')
                    .and_then(|r| r.strip_prefix(*number))
                    .is_some_and(|r| r.starts_with('.'))
        });
        if !has_heading {
            problems.push(format!(
                "section {number}: no `## {number}.` heading in `{path}`"
            ));
        }
    }
    problems
}

#[test]
fn every_style_guide_index_entry_names_an_existing_heading() {
    let root = root();
    let index = std::fs::read_to_string(root.join("StyleGuideAndTips.md")).unwrap();
    let problems = style_guide_problems(&index, &|p| std::fs::read_to_string(root.join(p)).ok());
    assert!(
        problems.is_empty(),
        "StyleGuideAndTips.md index: {problems:#?}"
    );
}

#[test]
fn the_style_guide_check_flags_a_planted_violation() {
    let index = "| 1 | Real | `a.md` |\n| 2 | Missing heading | `a.md` |\n| 3 | No file | `b.md` |\n| 9 | Exempt | `a.md` |\n";
    let read = |p: &str| (p == "a.md").then(|| "## 1. Real\ntext\n".to_string());
    let problems = style_guide_problems(index, &read);
    assert_eq!(problems.len(), 2, "{problems:#?}");
    assert!(problems[0].contains("section 2"));
    assert!(problems[1].contains("section 3"));
}
