//! Every hover text of the app, one built-in file (`config/texts/en.json`) looked up by key.
//! A key is the dotted path of the text in the file; a panel's tables hold keys and the call
//! site asks `text`. A text with a live value holds a `{name}` placeholder that `fill` replaces.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

const TEXTS_JSON: &str = include_str!("../config/texts/en.json");

/// Walks the nested objects, naming each string by its dotted path.
fn flatten(prefix: &str, value: &serde_json::Value, out: &mut HashMap<String, String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (name, inner) in map {
                let key = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}.{name}")
                };
                flatten(&key, inner, out);
            }
        }
        serde_json::Value::String(text) => {
            out.insert(prefix.to_string(), text.clone());
        }
        other => panic!("texts/en.json: {prefix} is {other}, not text or a group"),
    }
}

fn texts() -> &'static HashMap<String, String> {
    static TEXTS: OnceLock<HashMap<String, String>> = OnceLock::new();
    TEXTS.get_or_init(|| {
        let root = serde_json::from_str(TEXTS_JSON).expect("config/texts/en.json is malformed");
        let mut out = HashMap::new();
        flatten("", &root, &mut out);
        out
    })
}

/// The text of `key`; a missing key gives the key itself, so the gap shows on screen.
pub(crate) fn text(key: &'static str) -> &'static str {
    match texts().get(key) {
        Some(text) => text,
        None => {
            debug_assert!(false, "no text for the key {key}");
            key
        }
    }
}

/// The text of `key` with each `{name}` replaced by its value; the caller formats numbers.
// No text with a live value yet: the first caller arrives with the next panels.
#[allow(dead_code)]
pub(crate) fn fill(key: &'static str, args: &[(&str, &dyn Display)]) -> String {
    replace_placeholders(text(key), args)
}

fn replace_placeholders(template: &str, args: &[(&str, &dyn Display)]) -> String {
    args.iter()
        .fold(template.to_string(), |out, (name, value)| {
            out.replace(&format!("{{{name}}}"), &value.to_string())
        })
}

#[cfg(test)]
mod tests;
