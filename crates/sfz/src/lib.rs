//! A minimal parser for the subset of the SFZ format
//! (<https://sfzformat.com/>) a sample-based drum kit importer actually
//! needs — not a general-purpose SFZ engine. SFZ is a plain-text,
//! royalty-free, open instrument-definition format with a large amount
//! of free content already available in it (drum kits especially), so
//! importing it directly is what `plugins/slimphony_drumkit`'s own
//! "Import SFZ Kit" button is built on, rather than inventing a new
//! proprietary kit-sharing format from scratch.
//!
//! Opcodes covered: `sample`, `key`, `lokey`, `hikey`, `pitch_keycenter`,
//! `lovel`, `hivel`, `group`, `off_by`, `tune`, `volume`, `pan` — enough
//! to place a region on a key (or key range), pick a velocity layer,
//! resolve a choke group, and carry basic tuning/level/pan. Every
//! other real SFZ opcode (envelopes, filters, loop points, round-robin
//! selection logic, ...) is deliberately out of scope; an unrecognized
//! opcode is silently ignored rather than rejected, the same
//! "loosely standardized, forward-compatible" spirit the format itself
//! is designed around.
//!
//! `<region>` opcodes are layered on top of whatever the most recent
//! `<group>` (or `<master>`/`<global>`, treated identically here) set —
//! a real SFZ file commonly puts shared opcodes (like a choke `group`)
//! once on a `<group>` header rather than repeating them on every
//! region underneath it.

/// One `<region>` block, fully resolved against its own `<group>`'s
/// defaults (see this crate's own doc comment). `sample` is the raw,
/// unresolved path exactly as written in the file — SFZ paths are
/// relative to the `.sfz` file's own directory, which only a caller
/// that knows where the file came from can resolve.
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

/// Reads and parses the `.sfz` file at `path`, first resolving `
/// #include "relative/path.sfz"` directives (recursively, relative to
/// each file's own directory) and `#define $NAME value` macro
/// substitution — both confirmed real, common conventions by testing
/// directly against the real Tchimera Drum Kit (<https://github.com/
/// michaelwillis/tchimera-drum-kit>): its own `full_kit.sfz` is
/// *nothing but* five `#include` lines, and its per-drum files use
/// `#define` for both key numbers and sample-directory path fragments.
/// `parse` itself stays a pure, file-I/O-free function (real unit
/// tests build on it directly); this is the "load a real file from
/// disk" entry point `ui/drumkit_ui.rs`'s own "Import SFZ Kit" button
/// actually uses.
///
/// Best-effort, same as `parse` itself: an include that can't be read,
/// or one nested deeper than `MAX_INCLUDE_DEPTH`, just contributes
/// nothing rather than failing the whole import.
pub fn parse_file(path: &std::path::Path) -> Vec<SfzRegion> {
    let text = resolve_includes(path, 0);
    parse(&substitute_defines(&text))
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

/// Extracts a `"quoted string"`'s own contents from the start of `s`
/// (ignoring leading whitespace) — `#include "sfz/kick.sfz"`'s own
/// argument shape.
fn quoted(s: &str) -> Option<&str> {
    let s = s.trim_start().strip_prefix('"')?;
    let end = s.find('"')?;
    Some(&s[..end])
}

/// Walks `text` top to bottom, maintaining a *current* macro table
/// (`$NAME -> value`) that only ever reflects `#define`s seen *so far*
/// — each line is substituted against whatever's currently defined at
/// that point, and a later `#define $NAME ...` for the same name
/// replaces its value for every line *after* it, not before. This is
/// the standard C-preprocessor-style scoping, and it's a real,
/// necessary behavior here, not a nicety: the actual Tchimera Drum Kit
/// redefines `$SAMPLE_DIR` once per drum-type file (`kick.sfz` sets it
/// to `samples/kick`, `snare.sfz` later resets it to `samples/snare`,
/// and so on) — an earlier version of this function collected every
/// `#define` first and then blanket-replaced each name once across the
/// *whole* document, so whichever definition was collected first (the
/// first drum type `#include`d) silently won for every later drum
/// type's own use of the same macro name too, resolving their sample
/// paths into the wrong directory and making most of a real kit's own
/// pads fail to load with no visible error (`ui/drumkit_ui.rs`'s own
/// per-pad `load_pad` just returns `false` for a file that isn't
/// there). `#define` lines themselves are dropped from the output
/// (they're not a recognized SFZ opcode).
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

/// Parses `text` (an already-read `.sfz` file's own contents) into its
/// `<region>` list. Never fails outright — a malformed or empty file
/// just produces an empty (or partial) `Vec`, same "best-effort, not a
/// hard parser error" spirit real SFZ tooling uses, since a caller
/// importing a kit would rather see *some* pads populated than none.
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
            // A fresh `<group>` (or `<master>`/`<global>`, treated the
            // same here — this crate doesn't model the real spec's own
            // finer distinction between the three) replaces whatever
            // the previous one set, matching real SFZ's own "opcodes
            // apply until overridden" behavior.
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

/// Finds every `<...>` header in `text`, in order — `header_end` is the
/// byte offset right after the closing `>`, so `text[header_end..next
/// .header_start]` is exactly that tag's own content.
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

/// SFZ line comments run from `//` to end of line — doesn't account for
/// `//` inside a quoted value (this format's own opcode values are
/// essentially never quoted in practice), an accepted simplification
/// for this crate's own minimal scope.
fn strip_line_comments(text: &str) -> String {
    text.lines()
        .map(|line| line.find("//").map(|idx| &line[..idx]).unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Splits one tag's own content into `(opcode, value)` pairs.
/// Whitespace-separated, but a value can itself contain spaces (a
/// sample path with spaces in its filename, a common real-world case)
/// — handled by only starting a *new* opcode at a token that looks
/// like `identifier=...`, and folding every other whitespace-separated
/// token into the *current* opcode's own value instead.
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
    // The `key` opcode is real SFZ's own shorthand for "lokey = hikey =
    // pitch_keycenter = this value at once" — expand it if the region
    // didn't separately override any of the three.
    if let Some(key) = r.key {
        r.lokey.get_or_insert(key);
        r.hikey.get_or_insert(key);
        r.pitch_keycenter.get_or_insert(key);
    }
    r
}

/// A key/note opcode's value is either a plain MIDI number (`"60"`) or
/// a note name (`"c4"`, `"C#3"`, `"Eb2"`) — both are valid per the real
/// spec. Note names follow this app's own established `C4 = 60`
/// convention (`piano_roll::note_name`'s own doc comment), which
/// matches the SFZ spec's own default note-naming convention too.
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

        let regions = parse_file(&dir.join("main.sfz"));
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].sample, "kick.wav");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn include_and_define_compose_the_way_the_real_tchimera_kit_uses_them() {
        // A minimal reproduction of the real kit's own actual shape:
        // #include inside a <group> block providing the rest of that
        // group's own opcodes, plus a #define used both for a key
        // number and a path fragment — this exact combination is what
        // this crate's own `parse_file` was added for, after testing
        // against the real kit surfaced it (see `plans/N.DrumKit.md`).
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

        let regions = parse_file(&dir.join("kick.sfz"));
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].sample, "samples/kick/hit.wav");
        assert_eq!(regions[0].key, Some(36), "the <group>'s own key= should still apply to the region pulled in by the nested #include");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_macro_redefined_partway_through_only_affects_lines_after_it() {
        // A real, previously-missed bug: the actual Tchimera Drum Kit
        // redefines `$SAMPLE_DIR` once per drum-type file (kick.sfz ->
        // "samples/kick", then snare.sfz -> "samples/snare", included
        // one after another into the same top-level file) — an earlier
        // version of `substitute_defines` collected every `#define`
        // first, then blanket-replaced each name once across the whole
        // document, so whichever definition it saw *first* silently won
        // everywhere, resolving every later drum's own sample path into
        // the *first* drum's directory. `load_pad` then just failed to
        // find the file — no crash, no visible error, just most of a
        // real kit's own pads staying empty after import.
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
