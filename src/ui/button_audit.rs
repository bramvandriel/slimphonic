//! A source-grep test that keeps the DAW chrome on the one pill primitive
//! (`widgets::pill_button` / `pill` / `pill_toggle`): a stock egui button is only
//! allowed as a menu entry or in a plugin panel, never as a standalone button.

use std::path::{Path, PathBuf};

/// Marks an egui button that is deliberately not a pill (a menu entry, the hit area under
/// a painted widget). It sits on the button's line or on one of the three lines above it
/// (a call split over several lines starts above the `.button(`), and names the reason.
const MARKER: &str = "// not a pill:";

/// Plugin-panel files: their buttons are plugin pills (`PillStyle::PANEL` on the pill core),
/// so the stock-button audit leaves them out.
const PLUGIN_PANEL_FILES: &[&str] = &[
    "src/ui/schrittmacher_ui.rs",
    "src/ui/groovebox_ui.rs",
    "src/ui/triadic_synth_ui.rs",
    "src/ui/luthier_ui/top_view.rs",
    // The step row's cells are the Schrittmacher's and Groovebox's own pills.
    "src/ui/widgets/step_row.rs",
    // The preset bar is a plugin-panel element.
    "src/ui/preset_ui.rs",
    // Its popup menu entries.
    "src/ui/widgets/knob.rs",
];

/// Stock buttons the widened scan found in the DAW chrome, not yet decided: triage pending,
/// 2026-10-31. Listed by file and line; do not add to it.
const KNOWN_FINDINGS: &[(&str, usize)] = &[
    ("src/ui/file_browser.rs", 663),
    ("src/ui/file_browser.rs", 946),
    ("src/ui/file_browser.rs", 2484),
];

const OUTSIDE_UI: &[&str] = &["src/piano_roll.rs", "src/app_bake.rs", "src/app_freeze.rs"];

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs")
            && !crate::source_audit::is_test_module_file(&path)
        {
            out.push(path);
        }
    }
}

fn is_bare_button(line: &str) -> bool {
    let code = line.split("//").next().unwrap_or("");
    // `Button::new(` not preceded by a letter, so `RadioButton::new(` is not one.
    let plain_new = code
        .match_indices("Button::new(")
        .any(|(at, _)| !code[..at].ends_with(|c: char| c.is_alphanumeric()));
    code.contains(".button(") || plain_new || code.contains("add(Button")
}

/// A stock egui toggle, radio, checkbox or slider: the house widgets are `pill_toggle`, a
/// lit pill stack, `flat_field` and the knobs.
fn is_stock_control(line: &str) -> bool {
    let code = line.split("//").next().unwrap_or("");
    [
        "toggle_value(",
        "Slider::",
        ".radio(",
        ".radio_value(",
        ".checkbox(",
        "egui::Checkbox",
    ]
    .iter()
    .any(|p| code.contains(p))
}

/// Whether `lines[i]` is a stock widget with no marker on its line or the three above.
fn unmarked_stock_widget(lines: &[&str], i: usize) -> bool {
    (is_bare_button(lines[i]) || is_stock_control(lines[i]))
        && !lines[i.saturating_sub(3)..=i]
            .iter()
            .any(|l| l.contains(MARKER))
}

#[test]
fn no_bare_button_in_the_daw_chrome() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect(&root.join("src/ui"), &mut files);
    files.extend(OUTSIDE_UI.iter().map(|f| root.join(f)));
    let mut bad = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let name = path.file_name().unwrap().to_string_lossy();
        if PLUGIN_PANEL_FILES.contains(&rel.as_str())
            || name == "button_audit.rs"
            || name.contains("tests")
            || rel.contains("/tests/")
        {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let numbered = crate::source_audit::production_lines(&source);
        let lines: Vec<&str> = numbered.iter().map(|l| l.1).collect();
        for (i, line) in lines.iter().enumerate() {
            if unmarked_stock_widget(&lines, i)
                && !KNOWN_FINDINGS.contains(&(rel.as_str(), numbered[i].0))
            {
                bad.push(format!("{rel}:{}: {}", numbered[i].0, line.trim()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a stock egui button, toggle, radio, checkbox or slider in the DAW chrome: use \
         widgets::pill_button / pill / pill_toggle / flat_field, or mark a menu entry with `{MARKER} <why>`:\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_audit_finds_a_bare_button_and_honours_the_marker() {
    assert!(is_bare_button("    if ui.button(\"x\").clicked() {"));
    assert!(is_bare_button("        .add(egui::Button::new(label))"));
    assert!(!is_bare_button("    pill_button(ui, \"x\")"));
    assert!(!is_bare_button("    // a ui.button(\"x\") in a comment"));
    let planted = ["    ui.checkbox(&mut on, \"x\");"];
    assert!(unmarked_stock_widget(&planted, 0));
    let marked = ["    ui.checkbox(&mut on, \"x\"); // not a pill: a menu entry"];
    assert!(!unmarked_stock_widget(&marked, 0));
    let above = ["// not a pill: a menu entry", "ui", ".radio(a, \"x\")"];
    assert!(!unmarked_stock_widget(&above, 2));
    for line in [
        "ui.toggle_value(&mut a, \"x\")",
        "egui::Slider::new(&mut v, 0.0..=1.0)",
        "ui.radio_value(&mut a, 1, \"x\")",
        "egui::Checkbox::new(&mut c, l)",
    ] {
        assert!(is_stock_control(line), "{line}");
    }
    assert!(!is_stock_control("    // a ui.checkbox( in a comment"));
    let source = "fn a() {}\n#[cfg(test)]\nmod tests {\n    ui.button(\"x\");\n}\nfn b() {}\n";
    assert_eq!(crate::source_audit::production_lines(source).len(), 2);
}

/// Every pill face is painted by `widgets::pill_core` (in `buttons.rs`): no other file
/// fills a gradient rect for a button. A pad or other non-button face marks itself.
#[test]
fn no_second_pill_painter() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect(&root.join("src"), &mut files);
    let mut bad = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let name = path.file_name().unwrap().to_string_lossy();
        if rel == "src/ui/widgets/buttons.rs"
            || rel == "src/ui/widgets/look.rs"
            || name == "button_audit.rs"
            || name.contains("tests")
        {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let numbered = crate::source_audit::production_lines(&source);
        let lines: Vec<&str> = numbered.iter().map(|l| l.1).collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.contains("look::fill_rect(") {
                continue;
            }
            let from = i.saturating_sub(3);
            if !lines[from..=i].iter().any(|l| l.contains(MARKER)) {
                bad.push(format!("{rel}:{}: {}", numbered[i].0, line.trim()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a second pill painter: paint pill faces through widgets::pill_core, or mark a \
         non-pill face with `{MARKER} <why>`:\n{}",
        bad.join("\n")
    );
}

/// A widget that is off is inactive (`widget_state_scope`), never egui's faded
/// `add_enabled_ui`. A justified use marks itself `// not inactive: <why>` within three lines
/// above.
#[test]
fn no_add_enabled_ui_in_the_ui() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect(&root.join("src"), &mut files);
    let mut bad = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let name = path.file_name().unwrap().to_string_lossy();
        if name == "button_audit.rs" || name.contains("tests") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let numbered = crate::source_audit::production_lines(&source);
        let lines: Vec<&str> = numbered.iter().map(|l| l.1).collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.contains("add_enabled_ui") || line.trim_start().starts_with("//") {
                continue;
            }
            let from = i.saturating_sub(3);
            if !lines[from..=i]
                .iter()
                .any(|l| l.contains("// not inactive:"))
            {
                bad.push(format!("{rel}:{}: {}", numbered[i].0, line.trim()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "use widgets::widget_state_scope, or mark a justified use with \
         `// not inactive: <why>`:\n{}",
        bad.join("\n")
    );
}
