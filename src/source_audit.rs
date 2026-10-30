//! For the tests that scan source text (the button, field, dropdown, glyph and platform
//! audits): whether a file is a test module of its own. Those audits check production code
//! only; inside a file they stop at its first `#[cfg(test)]` module, and a file that is
//! itself a test module (declared `#[cfg(test)] mod x;` in its parent, or nested inside
//! one) has no production code at all.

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
