//! A minimal SFZ (<https://sfzformat.com/>) parser for what a drum-kit
//! importer needs: `sample`, `key`, `lokey`, `hikey`, `pitch_keycenter`,
//! `lovel`, `hivel`, `group`, `off_by`, `tune`, `volume`, `pan`. Other
//! opcodes are silently ignored. `<region>` opcodes layer on top of the
//! most recent `<group>` (or `<master>`/`<global>`, treated the same).

/// One `<region>`, resolved against its `<group>`. `sample` is the raw
/// path as written, relative to the `.sfz` file's directory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SfzRegion {
    pub sample: String,
    pub lokey: Option<i32>,
    pub hikey: Option<i32>,
    pub key: Option<i32>,
    pub pitch_keycenter: Option<i32>,
    pub lovel: Option<i32>,
    pub hivel: Option<i32>,
    pub group: Option<i32>,
    pub off_by: Option<i32>,
    pub tune: Option<i32>,
    pub volume: Option<f32>,
    pub pan: Option<f32>,
}

/// Reads and parses the `.sfz` at `path`, resolving `#include` (recursive,
/// relative to each file's directory) and `#define` substitution first;
/// the Tchimera Drum Kit uses both. `parse` stays file-I/O-free.
///
/// `Err` only if `path` itself can't be read -- a *nested* `#include`
/// that's unreadable or too deep still contributes nothing rather than
/// failing the whole parse (a missing sample file three includes deep
/// just means fewer regions, not a reason to reject the kit the user
/// actually pointed at), but silently returning zero regions for the
/// file the user themselves chose reads to them as "empty kit," not
/// "something's wrong" -- the caller can't tell those apart otherwise.
pub fn parse_file(path: &std::path::Path) -> Result<Vec<SfzRegion>, String> {
    std::fs::metadata(path).map_err(|e| e.to_string())?;
    let text = resolve_includes(path, 0);
    Ok(parse(&substitute_defines(&text)))
}

const MAX_INCLUDE_DEPTH: usize = 8;

fn resolve_includes(path: &std::path::Path, depth: usize) -> String {
    if depth > MAX_INCLUDE_DEPTH {
        return String::new();
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let base_dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let mut out = String::new();
    for line in text.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("#include") {
            if let Some(inc_path) = quoted(rest) {
                out.push_str(&resolve_includes(&base_dir.join(inc_path), depth + 1));
                out.push('\n');
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The contents of a `"quoted string"` at the start of `s`.
fn quoted(s: &str) -> Option<&str> {
    let s = s.trim_start().strip_prefix('"')?;
    let end = s.find('"')?;
    Some(&s[..end])
}

/// Walks `text` with a macro table reflecting only the `#define`s seen so
/// far: a later `#define` of the same name replaces it for later lines
/// only (C-preprocessor scoping). Necessary, not a nicety: the Tchimera
/// kit redefines `$SAMPLE_DIR` once per drum-type file, and collecting
/// every `#define` first resolved most pads into the wrong directory
/// with no visible error. `#define` lines are dropped from the output.
fn substitute_defines(text: &str) -> String {
    let mut current: Vec<(String, String)> = Vec::new();
    let mut out = String::new();
    for line in text.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("#define") {
            let mut parts = rest.trim().splitn(2, char::is_whitespace);
            if let (Some(name), Some(value)) = (parts.next(), parts.next()) {
                let value = value.trim().to_string();
                match current.iter_mut().find(|(n, _)| n == name) {
                    Some((_, v)) => *v = value,
                    None => current.push((name.to_string(), value)),
                }
            }
            continue;
        }
        let mut line_out = line.to_string();
        for (name, value) in &current {
            line_out = line_out.replace(name.as_str(), value.as_str());
        }
        out.push_str(&line_out);
        out.push('\n');
    }
    out
}

/// Parses `text` into its `<region>` list; never fails outright, a
/// malformed file just yields an empty or partial `Vec`.
pub fn parse(text: &str) -> Vec<SfzRegion> {
    let cleaned = strip_line_comments(text);
    let tags = find_tags(&cleaned);
    let mut regions = Vec::new();
    let mut group_opcodes: Vec<(String, String)> = Vec::new();

    for (idx, tag) in tags.iter().enumerate() {
        let content_end = tags
            .get(idx + 1)
            .map(|t| t.header_start)
            .unwrap_or(cleaned.len());
        let content = &cleaned[tag.header_end..content_end];
        let opcodes = tokenize_opcodes(content);
        match tag.name.as_str() {
            // A fresh `<group>` (or `<master>`/`<global>`) replaces the
            // previous one.
            "group" | "master" | "global" => group_opcodes = opcodes,
            "region" => {
                let mut merged = group_opcodes.clone();
                merged.extend(opcodes); // region opcodes override same-named group ones, since they're applied second
                regions.push(build_region(&merged));
            }
            _ => {}
        }
    }
    regions
}

struct TagPos {
    name: String,
    header_start: usize,
    header_end: usize,
}

/// Every `<...>` header in `text`, in order; `header_end` is the offset
/// right after the closing `>`.
fn find_tags(text: &str) -> Vec<TagPos> {
    let mut tags = Vec::new();
    let mut i = 0;
    while let Some(rel) = text[i..].find('<') {
        let start = i + rel;
        let Some(rel_end) = text[start..].find('>') else {
            break;
        };
        let end = start + rel_end + 1;
        let name = text[start + 1..end - 1].trim().to_lowercase();
        tags.push(TagPos {
            name,
            header_start: start,
            header_end: end,
        });
        i = end;
    }
    tags
}

/// Strips `//` comments to end of line (not inside quoted values, an
/// accepted simplification).
fn strip_line_comments(text: &str) -> String {
    text.lines()
        .map(|line| line.find("//").map(|idx| &line[..idx]).unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Splits a tag's content into `(opcode, value)` pairs; a value can
/// contain spaces (a sample path), so a new opcode starts only at an
/// `identifier=...` token.
fn tokenize_opcodes(block: &str) -> Vec<(String, String)> {
    let mut result = Vec::new();
    let mut current: Option<(String, String)> = None;
    for token in block.split_whitespace() {
        if let Some(eq) = token.find('=') {
            let key = &token[..eq];
            if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                if let Some((k, v)) = current.take() {
                    result.push((k, v.trim().to_string()));
                }
                current = Some((key.to_lowercase(), token[eq + 1..].to_string()));
                continue;
            }
        }
        if let Some((_, v)) = &mut current {
            if !v.is_empty() {
                v.push(' ');
            }
            v.push_str(token);
        }
    }
    if let Some((k, v)) = current {
        result.push((k, v.trim().to_string()));
    }
    result
}

fn build_region(opcodes: &[(String, String)]) -> SfzRegion {
    let mut r = SfzRegion::default();
    for (k, v) in opcodes {
        match k.as_str() {
            "sample" => r.sample = v.clone(),
            "key" => r.key = parse_key(v),
            "lokey" => r.lokey = parse_key(v),
            "hikey" => r.hikey = parse_key(v),
            "pitch_keycenter" => r.pitch_keycenter = parse_key(v),
            "lovel" => r.lovel = v.parse().ok(),
            "hivel" => r.hivel = v.parse().ok(),
            "group" => r.group = v.parse().ok(),
            "off_by" | "offby" => r.off_by = v.parse().ok(),
            "tune" => r.tune = v.parse().ok(),
            "volume" => r.volume = v.parse().ok(),
            "pan" => r.pan = v.parse().ok(),
            _ => {}
        }
    }
    // `key` is shorthand for lokey = hikey = pitch_keycenter.
    if let Some(key) = r.key {
        r.lokey.get_or_insert(key);
        r.hikey.get_or_insert(key);
        r.pitch_keycenter.get_or_insert(key);
    }
    r
}

/// A key opcode is a MIDI number (`"60"`) or a note name (`"c4"`,
/// `"C#3"`, `"Eb2"`), `C4 = 60`.
fn parse_key(s: &str) -> Option<i32> {
    if let Ok(n) = s.parse::<i32>() {
        return Some(n);
    }
    parse_note_name(s)
}

fn parse_note_name(s: &str) -> Option<i32> {
    let s = s.trim();
    let bytes = s.as_bytes();
    let base = match *bytes.first()? {
        b'c' | b'C' => 0,
        b'd' | b'D' => 2,
        b'e' | b'E' => 4,
        b'f' | b'F' => 5,
        b'g' | b'G' => 7,
        b'a' | b'A' => 9,
        b'b' | b'B' => 11,
        _ => return None,
    };
    let mut idx = 1;
    let mut semitone = base;
    match bytes.get(idx) {
        Some(b'#') | Some(b's') | Some(b'S') => {
            semitone += 1;
            idx += 1;
        }
        Some(b'b') | Some(b'B') => {
            semitone -= 1;
            idx += 1;
        }
        _ => {}
    }
    let octave: i32 = s[idx..].parse().ok()?;
    Some((octave + 1) * 12 + semitone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_single_plain_region() {
        let text = "<region> sample=kick.wav key=36";
        let regions = parse(text);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].sample, "kick.wav");
        assert_eq!(regions[0].lokey, Some(36));
        assert_eq!(regions[0].hikey, Some(36));
        assert_eq!(regions[0].pitch_keycenter, Some(36));
    }

    #[test]
    fn group_opcodes_apply_to_every_region_under_it() {
        let text = "
            <group> group=1 off_by=2
            <region> sample=hat_closed.wav key=42
            <region> sample=hat_closed2.wav key=42 lovel=64
        ";
        let regions = parse(text);
        assert_eq!(regions.len(), 2);
        for r in &regions {
            assert_eq!(r.group, Some(1));
            assert_eq!(r.off_by, Some(2));
        }
        assert_eq!(regions[1].lovel, Some(64));
    }

    #[test]
    fn a_region_opcode_overrides_the_group_default() {
        let text = "
            <group> volume=-3
            <region> sample=a.wav key=36 volume=-6
        ";
        let regions = parse(text);
        assert_eq!(regions[0].volume, Some(-6.0));
    }

    #[test]
    fn a_new_group_replaces_the_previous_ones_defaults() {
        let text = "
            <group> group=1
            <region> sample=a.wav key=36
            <group> group=2
            <region> sample=b.wav key=38
        ";
        let regions = parse(text);
        assert_eq!(regions[0].group, Some(1));
        assert_eq!(regions[1].group, Some(2));
    }

    #[test]
    fn line_comments_are_stripped() {
        let text = "
            <region> sample=a.wav key=36 // this is a comment, not an opcode
            // <region> sample=commented_out.wav key=99
        ";
        let regions = parse(text);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].sample, "a.wav");
    }

    #[test]
    fn unrecognized_opcodes_are_silently_ignored() {
        let text = "<region> sample=a.wav key=36 ampeg_release=0.4 lochan=1";
        let regions = parse(text);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].sample, "a.wav");
    }

    #[test]
    fn missing_opcodes_default_to_none() {
        let text = "<region> sample=a.wav";
        let regions = parse(text);
        assert_eq!(regions[0].lokey, None);
        assert_eq!(regions[0].lovel, None);
        assert_eq!(regions[0].group, None);
    }

    #[test]
    fn note_names_resolve_to_the_same_midi_number_as_this_apps_own_convention() {
        // "C4 = middle C = 60" — see `piano_roll::note_name`'s own doc comment.
        assert_eq!(parse_key("c4"), Some(60));
        assert_eq!(parse_key("C4"), Some(60));
        assert_eq!(parse_key("C#4"), Some(61));
        assert_eq!(parse_key("Db4"), Some(61));
        assert_eq!(parse_key("C-1"), Some(0));
        assert_eq!(parse_key("60"), Some(60));
    }

    #[test]
    fn sample_paths_with_spaces_are_kept_intact() {
        let text = r#"<region> sample=My Kick Drum.wav key=36 lovel=0"#;
        let regions = parse(text);
        assert_eq!(regions[0].sample, "My Kick Drum.wav");
        assert_eq!(regions[0].lovel, Some(0));
    }

    #[test]
    fn empty_or_malformed_text_produces_no_regions_rather_than_failing() {
        assert_eq!(parse(""), Vec::new());
        assert_eq!(parse("this isn't sfz at all, just some prose"), Vec::new());
    }

    #[test]
    fn defines_are_substituted_textually() {
        let text = "
            #define $KICK_KEY 36
            #define $SAMPLE_DIR samples/kick
            <region> sample=$SAMPLE_DIR/hit.wav key=$KICK_KEY
        ";
        let out = substitute_defines(text);
        let regions = parse(&out);
        assert_eq!(regions[0].sample, "samples/kick/hit.wav");
        assert_eq!(regions[0].key, Some(36));
    }

    #[test]
    fn include_pulls_in_another_files_own_content() {
        let dir = std::env::temp_dir().join(format!("sfz_include_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("kick.sfz"), "<region> sample=kick.wav key=36").unwrap();
        std::fs::write(dir.join("main.sfz"), "#include \"kick.sfz\"").unwrap();

        let regions = parse_file(&dir.join("main.sfz")).unwrap();
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].sample, "kick.wav");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn include_and_define_compose_the_way_the_real_tchimera_kit_uses_them() {
        // A minimal reproduction of the real kit's shape: `#include` inside
        // a `<group>`, plus a `#define` used for a key and a path fragment.
        let dir = std::env::temp_dir().join(format!("sfz_compose_test_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sfz")).unwrap();
        std::fs::write(dir.join("keymap.sfz"), "#define $KICK_KEY 36").unwrap();
        std::fs::write(
            dir.join("sfz").join("kick_hit.sfz"),
            "<region>\nsample=$SAMPLE_DIR/hit.wav\nhivel=127",
        )
        .unwrap();
        std::fs::write(
            dir.join("kick.sfz"),
            "#include \"keymap.sfz\"\n#define $SAMPLE_DIR samples/kick\n<group>\nkey=$KICK_KEY\n#include \"sfz/kick_hit.sfz\"",
        )
        .unwrap();

        let regions = parse_file(&dir.join("kick.sfz")).unwrap();
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].sample, "samples/kick/hit.wav");
        assert_eq!(regions[0].key, Some(36), "the <group>'s own key= should still apply to the region pulled in by the nested #include");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parse_file_on_a_missing_top_level_file_reports_an_error() {
        let result = parse_file(std::path::Path::new("/nonexistent/does/not/exist.sfz"));
        assert!(result.is_err());
    }

    #[test]
    fn parse_file_tolerates_a_missing_nested_include() {
        let dir =
            std::env::temp_dir().join(format!("sfz_missing_include_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.sfz"),
            "#include \"does_not_exist.sfz\"\n<region> sample=kick.wav key=36",
        )
        .unwrap();

        // The top-level file is real, so this must still succeed --
        // only the missing nested include contributes nothing.
        let regions = parse_file(&dir.join("main.sfz")).unwrap();
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].sample, "kick.wav");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_macro_redefined_partway_through_only_affects_lines_after_it() {
        // The Tchimera kit redefines `$SAMPLE_DIR` per drum-type file; an
        // earlier version let the first definition win everywhere, so most
        // pads silently failed to load.
        let text = "\
#define $SAMPLE_DIR samples/kick
<region>
sample=$SAMPLE_DIR/kick_hit.wav
key=36

#define $SAMPLE_DIR samples/snare
<region>
sample=$SAMPLE_DIR/snare_hit.wav
key=38
";
        let regions = parse(&substitute_defines(text));
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].sample, "samples/kick/kick_hit.wav");
        assert_eq!(regions[1].sample, "samples/snare/snare_hit.wav", "the second region should use the *redefined* $SAMPLE_DIR, not the first drum's own value");
    }
}
