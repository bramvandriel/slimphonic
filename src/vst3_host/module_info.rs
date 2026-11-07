//! A bundle's `moduleinfo.json` (VST3 SDK 3.7.5 and later): its classes, names, sub-categories
//! and Compatibility, read instead of loading the module, so the scan instantiates nothing for
//! a bundle that has one. The file is foreign input: capped at `MAX_BYTES`, written by
//! the SDK's own generator in a JSON5 dialect (trailing commas), read through `strip_json5`,
//! and any problem reported so the caller falls back to loading.

use super::*;
use serde::Deserialize;

/// Larger than any real file (ZL Equalizer 2's is 1.2 kB) by far.
pub(super) const MAX_BYTES: u64 = 1 << 20;
const MAX_CLASSES: usize = 1024;
/// Longer than `PClassInfo2`'s fields; a longer string is cut.
const MAX_TEXT_CHARS: usize = 256;

/// Where a bundle keeps it: `Contents/Resources/` (the SDK's place), else `Contents/` (an
/// early draft's).
fn path_in(bundle: &std::path::Path) -> Option<PathBuf> {
    [
        "Contents/Resources/moduleinfo.json",
        "Contents/moduleinfo.json",
    ]
    .iter()
    .map(|p| bundle.join(p))
    .find(|p| p.is_file())
}

/// The audio-module classes `bundle`'s moduleinfo lists, as binary `so_path`'s. `Ok(None)`
/// when there is no file, or when a class has no sub-categories (only loading can classify
/// it); `Err` for a file that can't be used.
pub(super) fn plugins_in_bundle(
    bundle: &std::path::Path,
    so_path: &std::path::Path,
) -> Result<Option<Vec<Vst3PluginInfo>>, String> {
    let Some(path) = path_in(bundle) else {
        return Ok(None);
    };
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        return Err(format!("moduleinfo.json is {size} bytes, over {MAX_BYTES}"));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("moduleinfo.json: {e}"))?;
    parse(&text, so_path)
}

#[derive(Deserialize)]
struct ModuleInfo {
    #[serde(rename = "Classes")]
    classes: Vec<ClassInfo>,
    #[serde(rename = "Compatibility", default)]
    compatibility: Vec<Compatibility>,
}

#[derive(Deserialize)]
struct ClassInfo {
    #[serde(rename = "CID")]
    cid: String,
    #[serde(rename = "Category")]
    category: String,
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Sub Categories", default)]
    sub_categories: SubCategories,
}

/// An array in the SDK's files; a `|` string (`PClassInfo2`'s form) accepted too.
#[derive(Deserialize)]
#[serde(untagged)]
enum SubCategories {
    List(Vec<String>),
    Text(String),
}

impl Default for SubCategories {
    fn default() -> Self {
        Self::List(Vec::new())
    }
}

impl SubCategories {
    /// `|`-joined, as `PClassInfo2` gives them.
    fn joined(&self) -> String {
        match self {
            Self::List(tokens) => tokens.join("|"),
            Self::Text(text) => text.clone(),
        }
    }
}

#[derive(Deserialize)]
struct Compatibility {
    #[serde(rename = "New")]
    new: String,
    #[serde(rename = "Old")]
    old: Vec<String>,
}

fn parse(text: &str, so_path: &std::path::Path) -> Result<Option<Vec<Vst3PluginInfo>>, String> {
    let info: ModuleInfo = serde_json::from_str(&strip_json5(text))
        .map_err(|e| format!("moduleinfo.json does not parse: {e}"))?;
    if info.classes.len() > MAX_CLASSES {
        return Err(format!(
            "moduleinfo.json lists {} classes",
            info.classes.len()
        ));
    }
    let mut replaces: Vec<(TUid, Vec<TUid>)> = Vec::new();
    for entry in &info.compatibility {
        let old = entry
            .old
            .iter()
            .map(|c| parse_cid(c))
            .collect::<Result<_, _>>()?;
        replaces.push((parse_cid(&entry.new)?, old));
    }
    let mut found = Vec::new();
    for class in &info.classes {
        // Only the processor's class: a controller class may say "Instrument" too (RipplerX).
        if class.category != AUDIO_MODULE_CLASS {
            continue;
        }
        let sub_categories = bounded(&class.sub_categories.joined());
        if sub_categories.is_empty() {
            return Ok(None);
        }
        let class_id = parse_cid(&class.cid)?;
        found.push(Vst3PluginInfo {
            so_path: so_path.to_path_buf(),
            class_id,
            name: bounded(&class.name),
            is_instrument: is_instrument_class(&sub_categories, || false),
            sub_categories,
            replaces: replaces
                .iter()
                .find(|(new, _)| *new == class_id)
                .map(|(_, old)| old.clone())
                .unwrap_or_default(),
        });
    }
    Ok(Some(found))
}

fn bounded(text: &str) -> String {
    text.chars().take(MAX_TEXT_CHARS).collect()
}

/// A class id as moduleinfo writes it: 32 hex digits of its canonical form (the four longs
/// in order), laid out as this system's `TUID`.
pub(super) fn parse_cid(hex: &str) -> Result<TUid, String> {
    let bad = || format!("bad class id {:?}", bounded(hex));
    if hex.len() != 32 || !hex.is_ascii() {
        return Err(bad());
    }
    let mut cid = [0u8; 16];
    for (i, byte) in cid.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| bad())?;
    }
    Ok(vst3_abi::from_canonical(cid))
}

/// The JSON5 the SDK's generator writes, as plain JSON: trailing commas before `}`/`]` and
/// `//` and `/* */` comments dropped, all outside strings only.
pub(super) fn strip_json5(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        out.push(escaped);
                    }
                }
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                for skipped in chars.by_ref() {
                    if skipped == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = '\0';
                for skipped in chars.by_ref() {
                    if last == '*' && skipped == '/' {
                        break;
                    }
                    last = skipped;
                }
                out.push(' ');
            }
            '}' | ']' => {
                let kept = out.trim_end_matches(char::is_whitespace).len();
                if out[..kept].ends_with(',') {
                    out.remove(kept - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape the SDK's generator writes (ZL Equalizer 2's file, with RipplerX's
    /// controller class that also says "Instrument" and a Compatibility block).
    const TRAILING_COMMAS: &str = r#"{
  "Name": "Example, \"quoted\" ]",
  // a comment
  "Factory Info": { "Vendor": "ZL", "Flags": { "Unicode": true, }, },
  "Compatibility": [ { "New": "ABCDEF019182FAEB5A6C697545717532", "Old": [ "00000000000000000000000000000001", ], }, ],
  "Classes": [
    {
      "CID": "ABCDEF019182FAEB5A6C697545717532",
      "Category": "Audio Module Class",
      "Name": "Synth, \"one\"", /* inline */
      "Sub Categories": [ "Instrument", "Synth", ],
      "Snapshots": [ ],
    },
    {
      "CID": "ABCDEF011234ABCD5A6C697545717532",
      "Category": "Component Controller Class",
      "Name": "Synth controller",
      "Sub Categories": [ "Instrument", ],
    },
    {
      "CID": "0102030405060708090A0B0C0D0E0F10",
      "Category": "Audio Module Class",
      "Name": "Pitch",
      "Sub Categories": [ "Fx", "Pitch Shift", ],
    },
  ],
}"#;

    #[test]
    fn a_trailing_comma_moduleinfo_parses_and_classifies_by_sub_category() {
        let so = std::path::Path::new("/b/X.vst3/Contents/x86_64-linux/X.so");
        let found = parse(TRAILING_COMMAS, so).unwrap().expect("described");
        let names: Vec<_> = found.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["Synth, \"one\"", "Pitch"],
            "the controller class is not listed"
        );
        assert!(found[0].is_instrument);
        assert_eq!(found[0].sub_categories, "Instrument|Synth");
        assert_eq!(
            vst3_abi::canonical(found[0].class_id),
            [
                0xAB, 0xCD, 0xEF, 0x01, 0x91, 0x82, 0xFA, 0xEB, 0x5A, 0x6C, 0x69, 0x75, 0x45, 0x71,
                0x75, 0x32
            ]
        );
        let mut old = [0u8; 16];
        old[15] = 1;
        assert_eq!(found[0].replaces, [vst3_abi::from_canonical(old)]);
        assert!(!found[1].is_instrument, "an Fx class is an effect");
        assert!(found[1].replaces.is_empty());
        assert!(found.iter().all(|p| p.so_path == so));
    }

    #[test]
    fn strip_json5_leaves_strings_alone() {
        let text = r#"{"a": "x, ] // not a comment, /* nor this */", "b": [1, 2,],}"#;
        let v: serde_json::Value = serde_json::from_str(&strip_json5(text)).unwrap();
        assert_eq!(v["a"], "x, ] // not a comment, /* nor this */");
        assert_eq!(v["b"], serde_json::json!([1, 2]));
    }

    /// A class with no sub-categories can only be classified by loading; anything malformed
    /// is an error (the caller warns and loads).
    #[test]
    fn what_falls_back_to_loading() {
        let so = std::path::Path::new("/x.so");
        let class = |cid: &str, subs: &str| {
            format!(
                r#"{{"Classes": [{{"CID": "{cid}", "Category": "Audio Module Class", "Name": "n", "Sub Categories": {subs}}}]}}"#
            )
        };
        let good = "0102030405060708090A0B0C0D0E0F10";
        assert!(parse(&class(good, "[]"), so).unwrap().is_none());
        assert!(
            parse(&class(good, r#""Instrument|Drum""#), so)
                .unwrap()
                .unwrap()[0]
                .is_instrument
        );
        assert!(parse(&class("0102", "[\"Fx\"]"), so).is_err());
        assert!(parse(&class(&"zz".repeat(16), "[\"Fx\"]"), so).is_err());
        assert!(parse("{\"Classes\": ", so).is_err());
        assert!(parse("{}", so).is_err(), "no Classes");
    }

    /// A real bundle directory: the file in `Contents/Resources/`, a too-large one refused,
    /// none at all `None`.
    #[test]
    fn a_bundles_moduleinfo_is_read_from_disk() {
        let tmp = crate::web_catalog::tools_tests::TempDir::new();
        let bundle = tmp.path().join("X.vst3");
        let so = bundle.join("Contents/x86_64-linux/X.so");
        assert!(plugins_in_bundle(&bundle, &so).unwrap().is_none());
        let resources = bundle.join("Contents/Resources");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::write(resources.join("moduleinfo.json"), TRAILING_COMMAS).unwrap();
        assert_eq!(plugins_in_bundle(&bundle, &so).unwrap().unwrap().len(), 2);
        std::fs::write(
            resources.join("moduleinfo.json"),
            vec![b' '; MAX_BYTES as usize + 1],
        )
        .unwrap();
        assert!(plugins_in_bundle(&bundle, &so).is_err());
    }
}
