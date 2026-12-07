use super::*;
use crate::source_audit::{production_files, production_lines};
use std::collections::BTreeSet;

fn all_texts() -> HashMap<String, String> {
    texts().clone()
}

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
    for (key, text) in all_texts() {
        assert!(!text.trim().is_empty(), "{key} is empty");
        assert!(!text.contains('\n'), "{key} has a line break");
        assert!(
            width(&text) <= 130,
            "{key} is {} wide, at most 130",
            width(&text)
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
        for call in ["texts::text(\"", "texts::fill(\""] {
            // Only the `texts::` spelling is a lookup; other `text(` functions exist.
            for (at, _) in code.match_indices(call) {
                let rest = &code[at + call.len()..];
                let key = rest.split('"').next().unwrap_or("").to_string();
                if call.starts_with("texts::fill") {
                    let args = rest.split_once(");").map_or(rest, |(args, _)| args);
                    let names = args
                        .split("(\"")
                        .skip(1)
                        .filter_map(|part| part.split_once("\","))
                        .map(|(name, _)| name.to_string())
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
    let known = all_texts();
    let uses = scan(&production_files(), &known);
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
    let known = all_texts();
    for (key, names) in scan(&production_files(), &known).fills {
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
fn fill_replaces_every_occurrence_of_each_named_placeholder() {
    let out = replace_placeholders("{a} then {b}, {a}", &[("a", &1.5), ("b", &"x")]);
    assert_eq!(out, "1.5 then x, 1.5");
    assert_eq!(width("{beats} beats"), 14);
}
