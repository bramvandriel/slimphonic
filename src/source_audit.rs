//! For the tests that scan source text (the button, field, dropdown, glyph and platform
//! audits): whether a file is a test module of its own. Those audits check production code
//! only: `production_lines` drops every `#[cfg(test)]` item inside a file and keeps the
//! code around it, and a file that is itself a test module (declared `#[cfg(test)] mod x;`
//! in its parent, or nested inside one) has no production code at all.

use std::path::{Path, PathBuf};

/// Whether `path` (a `.rs` file under `src/`) is compiled only for tests.
pub(crate) fn is_test_module_file(path: &Path) -> bool {
    let Some((name, parent)) = declared_in(path) else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(&parent) else {
        return false;
    };
    let declaration = format!("mod {name};");
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let declared_for_tests = lines
        .windows(2)
        .any(|w| w[0] == "#[cfg(test)]" && w[1] == declaration);
    declared_for_tests || is_test_module_file(&parent)
}

/// The production lines of `source` as (1-based line number, line): every `#[cfg(test)]`
/// item is dropped (a `mod x;` declaration, a `mod x { .. }` block, or any single fn, use,
/// const, impl or field) and everything after it is kept. A scan of lines, not a parse.
pub(crate) fn production_lines(source: &str) -> Vec<(usize, &str)> {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() != "#[cfg(test)]" {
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
