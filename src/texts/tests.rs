use super::*;
use crate::source_audit::{production_files, production_lines};
use std::collections::BTreeSet;

/// The `{name}` placeholders of a text, in order.
fn placeholders(text: &str) -> Vec<&str> {
    text.split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
        .collect()
}

/// A text's width as the tooltip sees it: a placeholder counts as eight characters.
fn width(text: &str) -> usize {
    let mut width = text.chars().count();
    for name in placeholders(text) {
        width = width + 8 - (name.chars().count() + 2);
    }
    width
}

#[test]
fn every_text_is_one_short_line() {
    let lines = TEXTS_JSON
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('"') && !l.ends_with('{'))
        .count();
    assert_eq!(lines, texts().len(), "a key appears twice in en.json");
    for (key, text) in texts() {
        assert!(!text.trim().is_empty(), "{key} is empty");
        assert!(!text.contains('\n'), "{key} has a line break");
        assert!(
            width(text) <= 130,
            "{key} is {} wide, at most 130",
            width(text)
        );
    }
}

/// The string literals of one line, outside comments.
fn literals(line: &str) -> Vec<String> {
    let (mut out, mut current) = (Vec::new(), None::<String>);
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match &mut current {
            Some(text) if c == '\\' => {
                text.extend(chars.get(i + 1));
                i += 1;
            }
            Some(text) if c == '"' => {
                out.push(std::mem::take(text));
                current = None;
            }
            Some(text) => text.push(c),
            None if c == '"' && i > 0 && chars[i - 1] == '\'' => {}
            None if c == '"' => current = Some(String::new()),
            None if c == '/' && chars.get(i + 1) == Some(&'/') => break,
            None => {}
        }
        i += 1;
    }
    out
}

/// The text up to the closing parenthesis of the call whose opening one precedes `s`.
fn call_args(s: &str) -> &str {
    let (mut depth, mut quoted, mut escaped) = (1, false, false);
    for (i, c) in s.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '(' | '[' if !quoted => depth += 1,
            ')' | ']' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    return &s[..i];
                }
            }
            _ => {}
        }
    }
    s
}

/// What the production code says about texts: every key a `text(..)`/`fill(..)` call names,
/// every literal that is a key, and each `fill` call's key with the argument names it passes.
struct Uses {
    called: BTreeSet<String>,
    literals: BTreeSet<String>,
    fills: Vec<(String, Vec<String>)>,
}

fn scan(files: &[(String, String)], known: &HashMap<String, String>) -> Uses {
    let mut uses = Uses {
        called: BTreeSet::new(),
        literals: BTreeSet::new(),
        fills: Vec::new(),
    };
    for (path, source) in files {
        if path == "texts.rs" {
            continue;
        }
        let code: String = production_lines(source)
            .iter()
            .map(|(_, line)| format!("{line}\n"))
            .collect();
        for line in code.lines() {
            uses.literals
                .extend(literals(line).into_iter().filter(|l| known.contains_key(l)));
        }
        for call in ["texts::text(", "texts::fill("] {
            // Only the `texts::` spelling is a lookup; other `text(` functions exist.
            for (at, _) in code.match_indices(call) {
                let rest = &code[at + call.len()..];
                let Some(rest) = rest.trim_start().strip_prefix('"') else {
                    continue;
                };
                let key = rest.split('"').next().unwrap_or("").to_string();
                if call.starts_with("texts::fill") {
                    let args = call_args(&code[at + call.len()..]);
                    let args: String = args.split_whitespace().collect();
                    let names = args
                        .split("(\"")
                        .skip(1)
                        .filter_map(|part| part.split_once("\","))
                        .map(|(name, _)| name)
                        .filter(|name| {
                            name.chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                        })
                        .map(str::to_string)
                        .collect();
                    uses.fills.push((key.clone(), names));
                }
                uses.called.insert(key);
            }
        }
    }
    uses
}

#[test]
fn every_key_the_source_names_exists_and_every_key_is_named() {
    let known = texts();
    let uses = scan(&production_files(), known);
    let unknown: Vec<_> = uses
        .called
        .iter()
        .filter(|k| !known.contains_key(*k))
        .collect();
    assert!(unknown.is_empty(), "keys with no text: {unknown:?}");
    let unused: Vec<_> = known
        .keys()
        .filter(|k| !uses.called.contains(*k) && !uses.literals.contains(*k))
        .collect();
    assert!(unused.is_empty(), "texts no source names: {unused:?}");
}

#[test]
fn a_fill_call_passes_exactly_the_placeholders_of_its_text() {
    let known = texts();
    for (key, names) in scan(&production_files(), known).fills {
        let text = known
            .get(&key)
            .unwrap_or_else(|| panic!("{key} has no text"));
        let (mut want, mut got) = (
            placeholders(text),
            names.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        want.sort_unstable();
        got.sort_unstable();
        assert_eq!(got, want, "{key}");
    }
}

#[test]
fn fill_replaces_the_named_placeholder() {
    let out = fill("top_menu.snap", &[("shortcut", &"S")]);
    assert_eq!(out, "Snap new clips to the grid (S)");
}

#[test]
fn the_scan_reads_a_format_value_and_a_call_broken_over_lines() {
    let source = "fn f() {\n    texts::fill(\"k\", &[(\"beats\", &format!(\"{:.2}\", b))]);\n    \
        texts::fill(\n        \"j\",\n        &[(\"bars\", &1)],\n    );\n    \
        match x {\n        A => texts::fill(\"m\", &[(\"a1\", &1)]),\n        B => texts::fill(\"n\", &[(\"b\", &2)]),\n    };\n}\n";
    let known = HashMap::new();
    let uses = scan(&[("x.rs".to_string(), source.to_string())], &known);
    assert_eq!(
        uses.fills,
        [
            ("k".to_string(), vec!["beats".to_string()]),
            ("j".to_string(), vec!["bars".to_string()]),
            ("m".to_string(), vec!["a1".to_string()]),
            ("n".to_string(), vec!["b".to_string()])
        ]
    );
}

/// The production lines whose `on_hover_text(`/`on_disabled_hover_text(` call takes a literal or
/// a `format!` (also when rustfmt moved the argument to the next line), unless the line or the
/// one above says `// not a text: <why>`.
fn typed_hovers(source: &str) -> Vec<usize> {
    let lines = production_lines(source);
    let mut found = Vec::new();
    for (i, (number, line)) in lines.iter().enumerate() {
        let Some(at) = ["on_hover_text(", "on_disabled_hover_text("]
            .iter()
            .filter_map(|call| line.find(call).map(|at| at + call.len()))
            .min()
        else {
            continue;
        };
        let mut argument = line[at..].trim();
        if argument.is_empty() {
            argument = lines.get(i + 1).map_or("", |next| next.1.trim());
        }
        let typed = ["\"", "format!(", "&format!("]
            .iter()
            .any(|start| argument.starts_with(start));
        let marked =
            line.contains("// not a text:") || (i > 0 && lines[i - 1].1.contains("// not a text:"));
        if typed && !marked {
            found.push(*number);
        }
    }
    found
}

#[test]
fn no_hover_text_is_typed_in_the_code() {
    let typed: Vec<String> = production_files()
        .iter()
        .filter(|(path, _)| !path.contains("luthier"))
        .flat_map(|(path, source)| {
            typed_hovers(source)
                .into_iter()
                .map(move |line| format!("{path}:{line}"))
        })
        .collect();
    assert!(
        typed.is_empty(),
        "hover texts typed in the code: move them into config/texts/en.json and call \
         texts::text/fill, or mark a data hover `// not a text: <why>`: {typed:?}"
    );
}

#[test]
fn the_hover_guard_sees_a_literal_a_format_and_a_broken_call_but_not_a_lookup_or_a_marker() {
    let cases = [
        ("r.on_hover_text(\"Hi\");", 1),
        ("r.on_disabled_hover_text(\"Hi\");", 1),
        ("r.on_hover_text(format!(\"{x}\"));", 1),
        ("r.on_hover_text(&format!(\"{x}\"));", 1),
        ("r.on_hover_text(\n    \"Hi\",\n);", 1),
        ("r.on_hover_text(texts::text(\"k\"));", 0),
        ("r.on_hover_text(path);", 0),
        ("r.on_hover_text(\"Hi\"); // not a text: a path", 0),
        (
            "// not a text: a path\nr.on_hover_text(&format!(\"{p}\"));",
            0,
        ),
    ];
    for (source, count) in cases {
        assert_eq!(typed_hovers(source).len(), count, "{source}");
    }
}
