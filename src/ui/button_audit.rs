//! A source-grep test that keeps the DAW chrome on the one pill primitive
//! (`widgets::pill_button` / `pill` / `pill_toggle`): a stock egui button is only
//! allowed as a menu entry or in a plugin panel, never as a standalone button. It also keeps
//! the plugin panels' gap between panes in `widgets::PANEL_ROW_GAP`.

use std::path::{Path, PathBuf};

/// Marks an egui button that is deliberately not a pill (a menu entry, the hit area under
/// a painted widget). It sits on the button's line or on one of the three lines above it
/// (a call split over several lines starts above the `.button(`), and names the reason.
const MARKER: &str = "// not a pill:";

/// Plugin-panel files: their buttons are plugin pills (`PillStyle::PANEL` on the pill core),
/// so the stock-button audit leaves them out. A file whose pills are all `button_pill`
/// (Schrittmacher, Groovebox) is not listed: a stock widget there fails the audit unless
/// marked `// not a pill: <why>`.
const PLUGIN_PANEL_FILES: &[&str] = &[
    "src/ui/triadic_synth_ui.rs",
    "src/ui/luthier_ui/top_view.rs",
    // The step row's cells are the Schrittmacher's and Groovebox's own pills.
    "src/ui/widgets/step_row.rs",
    // The preset bar is a plugin-panel element.
    "src/ui/preset_ui.rs",
    // Its popup menu entries.
    "src/ui/widgets/knob.rs",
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

/// Every file that draws DAW chrome.
fn chrome_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = OUTSIDE_UI.iter().map(|f| root.join(f)).collect();
    collect(&root.join("src/ui"), &mut files);
    collect(&root.join("src/piano_roll"), &mut files);
    files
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

/// egui's own submenu entry: its arrow is a box in our fonts, so a submenu is
/// `widgets::submenu`. No marker excuses it.
fn is_bare_menu_button(line: &str) -> bool {
    line.split("//")
        .next()
        .unwrap_or("")
        .contains(".menu_button(")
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
    let files = chrome_files(&root);
    let mut bad = Vec::new();
    for path in files {
        let rel = crate::source_audit::rel_slash(&path, &root);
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
            if unmarked_stock_widget(&lines, i) {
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
fn no_bare_menu_button_anywhere() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect(&root.join("src"), &mut files);
    let mut bad = Vec::new();
    for path in files {
        if path.file_name().is_some_and(|n| n == "button_audit.rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        for (n, line) in crate::source_audit::production_lines(&source) {
            if is_bare_menu_button(line) {
                let rel = crate::source_audit::rel_slash(&path, &root);
                bad.push(format!("{rel}:{n}: {}", line.trim()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a bare `.menu_button(`: use widgets::submenu:\n{}",
        bad.join("\n")
    );
}

/// The panels whose panes sit `PANEL_ROW_GAP` apart (src/ui/CLAUDE.md lesson 27).
const PANE_GAP_PANELS: &[&str] = &[
    "arpeggiatore",
    "chorus",
    "compressor",
    "deesser",
    "delay",
    "gate",
    "limiter",
    "piano",
    "reverb",
    "sampler",
    "saturation",
    "stereo_imager",
    "transient_shaper",
    "triadic_synth",
    "wummsgeber",
    "zuiver",
];

#[test]
fn plugin_panels_take_the_gap_between_panes_from_panes_rs() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect(&root.join("src/ui"), &mut files);
    let mut bad = Vec::new();
    for path in files {
        let rel = crate::source_audit::rel_slash(&path, &root);
        let panel = PANE_GAP_PANELS.iter().any(|p| {
            rel.strip_prefix("src/ui/")
                .is_some_and(|r| r.starts_with(&format!("{p}_ui")))
        });
        if !panel {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        for (n, line) in crate::source_audit::production_lines(&source) {
            let code = line.split("//").next().unwrap_or("");
            let typed_spacing = code.contains("item_spacing = egui::vec2(")
                && code
                    .split("vec2(")
                    .nth(1)
                    .is_some_and(|a| a.starts_with(|c: char| c.is_ascii_digit()));
            let own_gap = ["ROW_GAP: f32 = ", "PANE_GAP: f32 = "]
                .iter()
                .any(|c| code.trim_start().starts_with("const ") && code.contains(c));
            if typed_spacing || own_gap {
                bad.push(format!("{rel}:{n}: {}", line.trim()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a plugin panel types its own gap between panes: use widgets::PANEL_ROW_GAP:\n{}",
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
    assert!(is_bare_menu_button(
        "ui.menu_button(\"x\", |ui| {}); // not a pill: x"
    ));
    assert!(!is_bare_menu_button(
        "    // a ui.menu_button( in a comment"
    ));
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
        let rel = crate::source_audit::rel_slash(&path, &root);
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

/// A widget over a parameter gets its set value from `widgets/param_widget.rs`, never by
/// reaching into the control: that is what keeps the drawn (automated, modulated) and set values
/// apart in every widget.
#[test]
fn a_widget_reaches_a_parameters_value_only_through_the_primitive() {
    const EXCEPTION: &str = "// not the primitive:";
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![root.join("src/ui/effects_ui/generic_panel.rs")];
    collect(&root.join("src/ui/widgets"), &mut files);
    let mut bad = Vec::new();
    for path in files {
        let rel = crate::source_audit::rel_slash(&path, &root);
        if rel == "src/ui/widgets/param_widget.rs" {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let numbered = crate::source_audit::production_lines(&source);
        for (i, (number, line)) in numbered.iter().enumerate() {
            let reaches = [".value.get()", ".value.set(", "apply_user_edit("];
            // A line ending in `.value` is a chain rustfmt split.
            if !reaches.iter().any(|r| line.contains(r)) && !line.trim_end().ends_with(".value") {
                continue;
            }
            let from = i.saturating_sub(3);
            if !numbered[from..=i].iter().any(|l| l.1.contains(EXCEPTION)) {
                bad.push(format!("{rel}:{number}: {}", line.trim()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a widget reads or writes a parameter past `widgets::param_widget`: build it on that, \
         or mark the line with `{EXCEPTION} <why>`:\n{}",
        bad.join("\n")
    );
}

/// Marks a full-screen click-sensing layer that is deliberately not a modal's backdrop.
const NOT_A_MODAL: &str = "// not a modal:";

/// Every modal's backdrop comes from `widgets::modal_window`: a hand-built one (an `Area` with
/// a "backdrop" id, or a screen-sized `Sense::click()` allocation) is raised over its own
/// dialog by the first click on it and then takes every click, disabling the dialog.
#[test]
fn no_second_modal_backdrop() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect(&root.join("src"), &mut files);
    let mut bad = Vec::new();
    for path in files {
        let rel = crate::source_audit::rel_slash(&path, &root);
        let name = path.file_name().unwrap().to_string_lossy();
        if rel == "src/ui/widgets/popups.rs" || name == "button_audit.rs" || name.contains("tests")
        {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let numbered = crate::source_audit::production_lines(&source);
        let lines: Vec<&str> = numbered.iter().map(|l| l.1).collect();
        for (i, line) in lines.iter().enumerate() {
            let named = line.contains("backdrop\"");
            let to = (i + 2).min(lines.len() - 1);
            let screen_wide = line.contains("allocate_exact_size(")
                && line.contains(".size()")
                && lines[i..=to].iter().any(|l| l.contains("Sense::click()"));
            if !(named || screen_wide) {
                continue;
            }
            let from = i.saturating_sub(3);
            if !lines[from..=i].iter().any(|l| l.contains(NOT_A_MODAL)) {
                bad.push(format!("{rel}:{}: {}", numbered[i].0, line.trim()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a second modal backdrop: build the dialog on widgets::modal_window, or mark a layer \
         that is not a modal's with `{NOT_A_MODAL} <why>`:\n{}",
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
        let rel = crate::source_audit::rel_slash(&path, &root);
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

/// Marks a stroke that is a line (curve, grid, playhead, cable, icon art) and so keeps its own
/// width. It sits on the stroke's line, the one after it (a width on its own line) or one of
/// the three above, and names what the line is.
const LINE_MARKER: &str = "// line, not a border:";

/// The literal width of a `Stroke::new(` on `lines[i]`, when it is one and not 1.0: the width
/// may sit on the next line (a call rustfmt split).
fn wide_literal_stroke(lines: &[&str], i: usize) -> Option<f32> {
    let code = lines[i].split("//").next().unwrap_or("");
    let at = code.find("Stroke::new(")? + "Stroke::new(".len();
    let mut rest = code[at..].trim_start();
    if rest.is_empty() {
        rest = lines.get(i + 1)?.trim_start();
    }
    let literal: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    literal.parse::<f32>().ok().filter(|w| *w != 1.0)
}

fn unmarked_wide_stroke(lines: &[&str], i: usize) -> bool {
    wide_literal_stroke(lines, i).is_some()
        && !lines[i.saturating_sub(3)..=(i + 1).min(lines.len() - 1)]
            .iter()
            .any(|l| l.contains(LINE_MARKER))
}

#[test]
fn no_border_wider_than_one_pixel() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let files = chrome_files(&root);
    let mut bad = Vec::new();
    for path in files {
        let rel = crate::source_audit::rel_slash(&path, &root);
        if rel.ends_with("button_audit.rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let numbered = crate::source_audit::production_lines(&source);
        let lines: Vec<&str> = numbered.iter().map(|l| l.1).collect();
        for i in 0..lines.len() {
            if unmarked_wide_stroke(&lines, i) {
                bad.push(format!("{rel}:{}: {}", numbered[i].0, lines[i].trim()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a border is `theme::BORDER_WIDTH`; a line that is not a border carries \
         `{LINE_MARKER} <what>`:\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_border_audit_finds_a_wide_stroke_and_honours_the_marker() {
    let planted = ["    painter.rect_stroke(r, 2.0, Stroke::new(2.0_f32, c), kind);"];
    assert!(unmarked_wide_stroke(&planted, 0));
    let split = ["Stroke::new(", "    1.5_f32,"];
    assert!(unmarked_wide_stroke(&split, 0));
    let thin = [
        "Stroke::new(1.0_f32, c)",
        "Stroke::new(theme::BORDER_WIDTH, c)",
    ];
    assert!(!unmarked_wide_stroke(&thin, 0) && !unmarked_wide_stroke(&thin, 1));
    let marked = ["Stroke::new(2.0_f32, c) // line, not a border: a curve"];
    assert!(!unmarked_wide_stroke(&marked, 0));
}
