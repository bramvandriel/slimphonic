//! `song_time_is_converted_only_in_time_rs`: no source file but `time.rs` does tempo arithmetic;
//! beats, seconds and frames convert through `time.rs` (one rounding rule).
//! A line that is not song time (an LFO rate in Hz, a delay sync) carries
//! `// not song time: <why>` on it or on one of the three lines above.

use std::path::Path;

const MARKER: &str = "// not song time:";
/// Names that hold a tempo in BPM; a `*` or `/` right next to one is tempo arithmetic.
const TEMPO_NAMES: [&str; 5] = ["tempo", "tempo64", "tempo_bpm", "bpm", "song_bpm"];
/// Names of the derived factors a one-liner invents.
const FACTOR_NAMES: [&str; 5] = [
    "beats_per_frame",
    "frames_per_beat",
    "seconds_per_beat",
    "samples_per_beat",
    "beats_per_second",
];

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `code` (a line without its comment) has the literal 60 as a float, the minutes
/// to seconds factor.
fn has_sixty(code: &str) -> bool {
    let mut from = 0;
    while let Some(at) = code[from..].find("60") {
        let i = from + at;
        let before = code[..i].chars().next_back();
        let after = &code[i + 2..];
        let standalone = !before.is_some_and(|c| is_ident(c) || c == '.');
        let float = after.starts_with(".0")
            || after.starts_with("_f64")
            || after.starts_with("f64")
            || (after.starts_with('.') && !after[1..].starts_with(|c: char| c.is_alphabetic()));
        if standalone && float {
            return true;
        }
        from = i + 2;
    }
    false
}

/// Whether `code` multiplies or divides a tempo name, or names a derived factor.
fn has_tempo_arithmetic(code: &str) -> bool {
    let chars: Vec<char> = code.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if !is_ident(chars[i]) || chars[i].is_ascii_digit() && (i == 0 || !is_ident(chars[i - 1])) {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && is_ident(chars[i]) {
            i += 1;
        }
        let word: String = chars[start..i].iter().collect();
        if FACTOR_NAMES.contains(&word.as_str()) {
            return true;
        }
        if !TEMPO_NAMES.contains(&word.as_str()) {
            continue;
        }
        let next = chars[i..].iter().find(|c| !c.is_whitespace());
        let mut b = start;
        // Step back over a `self.` / `x.` receiver to the operator before the name.
        while b >= 2 && chars[b - 1] == '.' && is_ident(chars[b - 2]) {
            b -= 1;
            while b > 0 && is_ident(chars[b - 1]) {
                b -= 1;
            }
        }
        let prev = chars[..b].iter().rev().find(|c| !c.is_whitespace());
        let op = |c: Option<&char>| matches!(c, Some('*') | Some('/'));
        if op(next) || op(prev) {
            return true;
        }
    }
    false
}

/// Whether `code` talks about tempo or beats: outside the engine a float 60 is also a dB
/// floor, a MIDI note or a timeout, so it counts only next to one of these words.
fn mentions_tempo(code: &str) -> bool {
    let lower = code.to_lowercase();
    ["tempo", "bpm", "beat"].iter().any(|w| lower.contains(w))
}

/// The `file:line` of every line in `source` (production lines only) that converts song time.
fn violations(file: &str, source: &str) -> Vec<String> {
    let strict = covered(file);
    let all: Vec<&str> = source.lines().collect();
    crate::source_audit::production_lines(source)
        .into_iter()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| {
            let code = line.split("//").next().unwrap_or("");
            (has_sixty(code) && (strict || mentions_tempo(code))) || has_tempo_arithmetic(code)
        })
        .filter(|(n, _)| {
            let from = n.saturating_sub(4);
            !all[from..*n].iter().any(|l| l.contains(MARKER))
        })
        .map(|(n, line)| format!("{file}:{n}: {}", line.trim()))
        .collect()
}

/// Whether `rel` (relative to `src/`) is an engine file, where every float 60 counts.
fn covered(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    rel == "audio.rs"
        || rel.starts_with("audio/")
        || rel.starts_with("midi_sync/")
        || rel == "clip_mix.rs"
        || rel == "live_events.rs"
        || rel == "instrument.rs"
        || rel == "app_freeze.rs"
        || (rel == name && name.starts_with("take_"))
}

fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn song_time_is_converted_only_in_time_rs() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    let mut found = Vec::new();
    for path in files {
        let rel = path.strip_prefix(&src).unwrap().display().to_string();
        if rel == "time.rs" || crate::source_audit::is_test_module_file(&path) {
            continue;
        }
        found.extend(violations(&rel, &std::fs::read_to_string(&path).unwrap()));
    }
    assert!(
        found.is_empty(),
        "tempo arithmetic outside time.rs (use its functions, or mark a line that is not song \
         time `{MARKER} <why>`):\n{}",
        found.join("\n")
    );
}

/// Where the audio thread takes the installed tempo map: once per block, in `mix_callback`,
/// after the refresh, so every reader of the block sees the same map.
const MAP_READ: &str = "tempo_map.current(";

/// The `file:line` of every production line in `source` that reads the installed map.
fn map_reads(file: &str, source: &str) -> Vec<String> {
    crate::source_audit::production_lines(source)
        .into_iter()
        .filter(|(_, line)| !line.trim_start().starts_with("//") && line.contains(MAP_READ))
        .map(|(n, line)| format!("{file}:{n}: {}", line.trim()))
        .collect()
}

#[test]
fn the_installed_tempo_map_is_read_once_per_block_in_mix_callback() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    let mut found = Vec::new();
    for path in files {
        let rel = path.strip_prefix(&src).unwrap().display().to_string();
        if crate::source_audit::is_test_module_file(&path) {
            continue;
        }
        found.extend(map_reads(&rel, &std::fs::read_to_string(&path).unwrap()));
    }
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("audio.rs:"), "{found:?}");
    let audio = std::fs::read_to_string(src.join("audio.rs")).unwrap();
    let callback = audio.find("fn mix_callback(").expect("mix_callback");
    let read = audio.find(MAP_READ).unwrap();
    let begin = audio
        .find("begin_block(\n")
        .expect("the call to begin_block");
    assert!(
        callback < read && read < begin,
        "read after the fn starts, before begin_block"
    );
}

#[test]
fn the_map_audit_flags_a_planted_second_read() {
    assert_eq!(
        map_reads("x.rs", "let g = shared.tempo_map.current();").len(),
        1
    );
    assert!(map_reads("x.rs", "// shared.tempo_map.current()").is_empty());
    assert!(map_reads(
        "x.rs",
        "#[cfg(test)]\nfn t() { shared.tempo_map.current(); }"
    )
    .is_empty());
}

#[test]
fn the_song_time_audit_flags_planted_violations_and_honours_the_marker() {
    let planted = [
        "let beats = samples / rate / 60.0 * tempo;",
        "let s = (beats / tempo_bpm * 60.0 * sr) as i64;",
        "let x = self.tempo * 2.0;",
        "let spb = 1.0 / bpm;",
        "let f = frames_per_beat;",
        "let q = 60f64 / t;",
    ];
    assert_eq!(
        violations("ui/x.rs", "let s = beats * 60.0 / bpm_of(row);").len(),
        1
    );
    assert!(violations("ui/x.rs", "let floor = -60.0;").is_empty());
    for line in planted {
        assert_eq!(violations("audio/x.rs", line).len(), 1, "{line}");
    }
    let fine = [
        "let seconds = frames as f64 / rate;",
        "let t = tempo.max(1.0);",
        "let x = 160.0 * a;",
        "let y = 0.60 * a;",
        "// beats / tempo * 60.0 in a comment",
        "let m = x60.0;",
        "let b = bpm_at(3) + 1;",
    ];
    for line in fine {
        assert!(violations("x.rs", line).is_empty(), "{line}");
    }
    let marked = "// not song time: an LFO rate in Hz\nlet hz = cycles_per_minute / 60.0;";
    assert!(violations("x.rs", marked).is_empty());
    let test_only = "#[cfg(test)]\nfn t() { let a = 120.0 / 60.0; }";
    assert!(violations("x.rs", test_only).is_empty());
}

const RANGE_MARKER: &str = "// not a tempo bound:";

/// Whether `code` has a numeric literal range (`40.0..=300.0`) or a two-literal clamp
/// (`.clamp(20.0, 300.0)`) reaching 100 or more: the shape of a tempo bound.
fn has_literal_bounds(code: &str) -> bool {
    let chars: Vec<char> = code.chars().collect();
    let is_num = |c: Option<&char>| c.is_some_and(|c| c.is_ascii_digit());
    for (i, window) in chars.windows(2).enumerate() {
        if window == ['.', '.'] {
            let mut after = i + 2;
            if chars.get(after) == Some(&'=') {
                after += 1;
            }
            let end: String = chars[after.min(chars.len())..]
                .iter()
                .take_while(|c| c.is_ascii_digit() || **c == '.' || **c == '_')
                .collect();
            let big = end
                .replace('_', "")
                .parse::<f64>()
                .is_ok_and(|v| v >= 100.0);
            if i > 0 && is_num(chars.get(i - 1)) && big {
                return true;
            }
        }
    }
    let Some(at) = code.find(".clamp(") else {
        return false;
    };
    let args = code[at + ".clamp(".len()..].split(')').next().unwrap_or("");
    let literal = |s: &str| s.trim().parse::<f64>().ok();
    matches!(args.split(',').collect::<Vec<_>>().as_slice(),
        [a, b] if literal(a).is_some() && literal(b).is_some_and(|v| v >= 100.0))
}

/// The `file:line` of every production line in `source` that writes a tempo range literal.
fn tempo_range_literals(file: &str, source: &str) -> Vec<String> {
    let all: Vec<&str> = source.lines().collect();
    crate::source_audit::production_lines(source)
        .into_iter()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| {
            let code = line.split("//").next().unwrap_or("");
            let lower = code.to_lowercase();
            (lower.contains("tempo") || lower.contains("bpm")) && has_literal_bounds(code)
        })
        .filter(|(n, _)| {
            let from = n.saturating_sub(4);
            !all[from..*n].iter().any(|l| l.contains(RANGE_MARKER))
        })
        .map(|(n, line)| format!("{file}:{n}: {}", line.trim()))
        .collect()
}

#[test]
fn the_tempo_range_is_written_once_in_time_rs() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    let mut found = Vec::new();
    for path in files {
        let rel = path.strip_prefix(&src).unwrap().display().to_string();
        if rel == "time.rs" || crate::source_audit::is_test_module_file(&path) {
            continue;
        }
        found.extend(tempo_range_literals(
            &rel,
            &std::fs::read_to_string(&path).unwrap(),
        ));
    }
    assert!(
        found.is_empty(),
        "a tempo range literal outside time.rs (use `time::TEMPO_RANGE`, or mark a search \
         window `{RANGE_MARKER} <why>`):\n{}",
        found.join("\n")
    );
}

#[test]
fn the_tempo_range_audit_flags_a_planted_second_range_literal() {
    let planted = [
        "egui::DragValue::new(&mut self.tempo_bpm).range(20.0..=300.0)",
        "if !(40.0..=300.0).contains(&tempo) {",
        "let bpm = measured.clamp(20.0, 300.0);",
        "const BPM_RANGE: RangeInclusive<f64> = 60.0..=200.0;",
    ];
    for line in planted {
        assert_eq!(tempo_range_literals("x.rs", line).len(), 1, "{line}");
    }
    let fine = [
        "let bpm = measured.clamp(lo, hi);",
        "let tempo = TEMPO_RANGE.contains(&t);",
        "for i in 0..10 { let tempo = 1; }",
        "let volume = v.clamp(0.0, 1.0);",
        "let secs = seconds_at(tempo_bpm).clamp(0.05, 2.0);",
        "// tempo 40.0..=300.0 in a comment",
        "let x = (0.0..=1.0).contains(&swing);",
    ];
    for line in fine {
        assert!(tempo_range_literals("x.rs", line).is_empty(), "{line}");
    }
    let marked = "// not a tempo bound: search window\nconst R: Range = 60.0..=200.0; // bpm";
    assert!(tempo_range_literals("x.rs", marked).is_empty());
}
