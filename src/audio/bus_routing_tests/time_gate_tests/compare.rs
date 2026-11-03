//! The difference report: today's engine against a set of logs and renders written by
//! `write_time_gate_logs` (the baseline). Per project and mode it lists the events that
//! moved (a histogram of the shift in frames, by kind), every event that breaks plan Z1a's
//! rule (a position moves 0 or +1 frame, a length -1, 0 or +1, never earlier, never more),
//! and the audio's sample-diff counts. Events are compared at their *song* frame (where in the
//! song they sound, found from the block's playhead and its loop wrap), not their output frame:
//! a loop's lap is a whole number of frames, so a lap one frame longer or shorter moves the
//! block grid against the song for every later lap without moving any event in the song.
//! `SLIMPHONIC_TIME_GATE_BASELINE=<dir> cargo test --bin slimphonic compare_time_gate_logs -- --ignored --nocapture`

use super::*;
use std::collections::BTreeMap;

/// One log line, taken apart.
#[derive(Debug)]
struct Line {
    kind: &'static str,
    /// What identifies the event across the two logs (with its occurrence number).
    key: String,
    block: u32,
    off: Option<u32>,
    /// Position-like numbers (frames) that may move 0 or +1, by name.
    positions: Vec<(&'static str, i64)>,
    /// Length-like numbers that may move -1, 0 or +1.
    lengths: Vec<(&'static str, i64)>,
    /// Anything else that has to stay as it is, as text.
    exact: String,
    /// A float to report the largest change of (a parameter value).
    value: Option<f64>,
    /// The beat position a `position` line carries, exact.
    beats: Option<f64>,
}

fn number_after(tokens: &[&str], word: &str) -> i64 {
    let at = tokens.iter().position(|t| *t == word).unwrap();
    tokens[at + 1].parse().unwrap()
}

fn parse(line: &str) -> Line {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let mut l = Line {
        kind: "",
        key: String::new(),
        block: 0,
        off: None,
        positions: Vec::new(),
        lengths: Vec::new(),
        exact: String::new(),
        value: None,
        beats: None,
    };
    if tokens[0].starts_with('t') {
        // t{track} clip {id} start S len L source X fade_in A fade_out B declick C
        l.kind = "clip";
        l.key = format!("{} clip {}", tokens[0], tokens[2]);
        l.positions.push(("start", number_after(&tokens, "start")));
        for name in ["len", "source", "fade_in", "fade_out", "declick"] {
            l.lengths.push((name, number_after(&tokens, name)));
        }
        return l;
    }
    l.block = tokens[0][1..].parse().unwrap();
    let mut rest = &tokens[1..];
    if let Some(off) = rest[0].strip_prefix('+') {
        l.off = Some(off.parse().unwrap());
        rest = &rest[1..];
    }
    let joined = |r: &[&str]| r.join(" ");
    match rest {
        ["playhead", before, "+", frames, "->", after] => {
            l.kind = "playhead";
            l.key = format!("b{} playhead", l.block);
            l.positions.push(("before", before.parse().unwrap()));
            l.positions.push(("after", after.parse().unwrap()));
            l.exact = (*frames).to_string();
        }
        ["wrap", before, "->", after] => {
            l.kind = "wrap";
            l.key = format!("b{} wrap", l.block);
            l.positions.push(("before", before.parse().unwrap()));
            l.positions.push(("after", after.parse().unwrap()));
        }
        [src, "pos", ..] => {
            l.kind = "position";
            l.key = format!("b{} {src} pos", l.block);
            l.positions
                .push(("playhead", number_after(rest, "playhead")));
            let bits = u64::from_str_radix(rest[4].trim_matches(['(', ')']), 16).unwrap();
            l.beats = Some(f64::from_bits(bits));
            let at = rest.iter().position(|t| *t == "clock").unwrap();
            // The clock and the playing flag are exact; the tempo and loop are compared as text
            // too (the loop's beats are exact), the playhead and the beats are the moving part.
            l.exact = joined(&rest[at..]);
        }
        [src, "param", value, ..] => {
            l.kind = "param";
            l.key = format!("b{} {src} param", l.block);
            l.value = Some(value.parse().unwrap());
        }
        [src, "expr", note, kind, value, ..] => {
            l.kind = "expression";
            l.key = format!("{src} expr {note} {kind}");
            l.exact = (*value).to_string();
        }
        [src, what, ..] if ["on", "off"].contains(what) => {
            l.kind = if *what == "on" { "note_on" } else { "note_off" };
            l.key = format!("{src} {}", joined(&rest[1..]));
        }
        [src, ..] if src.starts_with('t') => {
            l.kind = if rest[1].starts_with("cc") {
                "cc"
            } else {
                "pitch_bend"
            };
            l.key = joined(rest);
        }
        ["clock", ..] => {
            l.kind = if rest[1] == "Tick" {
                "clock_tick"
            } else {
                "clock_other"
            };
            l.key = joined(rest);
        }
        ["click"] => {
            l.kind = "click";
            l.key = "click".to_string();
        }
        _ => panic!("unparsed log line: {line}"),
    }
    l
}

/// What a block did, from its playhead, wrap and position lines.
#[derive(Clone, Default)]
struct Block {
    base: i64,
    frames: i64,
    after: Option<i64>,
    /// The block's playhead came from a position line (what the plugin saw: the playhead
    /// after a tempo rescale, or the loop start when the block starts past the loop end).
    from_position: bool,
    tempo: f32,
    loop_beats: (f64, f64),
}

fn blocks(text: &str) -> BTreeMap<u32, Block> {
    let mut out: BTreeMap<u32, Block> = BTreeMap::new();
    for line in text.lines() {
        let l = parse(line);
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let entry = out.entry(l.block).or_default();
        match l.kind {
            "playhead" => {
                if !entry.from_position {
                    entry.base = l.positions[0].1;
                }
                entry.after = Some(l.positions[1].1);
                entry.frames = l.exact.parse().unwrap();
            }
            "position" => {
                if !entry.from_position {
                    entry.base = l.positions[0].1;
                    entry.from_position = true;
                }
                entry.tempo = tokens[tokens.iter().position(|t| *t == "tempo").unwrap() + 1]
                    .parse()
                    .unwrap();
                let span = tokens[tokens.iter().position(|t| *t == "loop").unwrap() + 1];
                let (a, b) = span.split_once("..").unwrap();
                entry.loop_beats = (a.parse().unwrap(), b.parse().unwrap());
            }
            _ => {}
        }
    }
    out
}

/// Beats to a frame the way each side of the comparison did it.
fn to_frame(beats: f64, tempo: f32, rounded: bool) -> i64 {
    if rounded {
        crate::time::frame_at_beat(beats, tempo as f64, RATE as f64)
    } else {
        (beats / tempo as f64 * 60.0 * RATE as f64) as i64
    }
}

/// Where in the song an event of block `l.block` at offset `l.off` sounds. A block that wraps
/// plays up to the loop end, then from the loop start.
fn song_frame(l: &Line, blocks: &BTreeMap<u32, Block>, rounded: bool) -> i64 {
    let off = l.off.unwrap_or(0) as i64;
    let Some(b) = blocks.get(&l.block) else {
        return off;
    };
    // A tempo change rescales the playhead inside the block, which the log shows as a wrap
    // before the rescale; a real wrap is a block that does not end where it began plus its length.
    if b.after.is_none_or(|after| after == b.base + b.frames) {
        return b.base + off;
    }
    let start = to_frame(b.loop_beats.0, b.tempo, rounded);
    let end = to_frame(b.loop_beats.1, b.tempo, rounded);
    let w = (end - b.base).clamp(0, b.frames);
    assert_eq!(
        start + b.frames - w,
        b.after.unwrap(),
        "block {} does not wrap where the loop says",
        l.block
    );
    if off < w {
        b.base + off
    } else {
        start + off - w
    }
}

/// Lines keyed by (key, occurrence number).
fn keyed(text: &str) -> BTreeMap<(String, usize), Line> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let l = parse(line);
        let n = seen.entry(l.key.clone()).or_insert(0);
        out.insert((l.key.clone(), *n), l);
        *n += 1;
    }
    out
}

fn count(by_kind: &mut BTreeMap<&'static str, Moved>, kind: &'static str, shift: i64) {
    *by_kind
        .entry(kind)
        .or_default()
        .histogram
        .entry(shift)
        .or_default() += 1;
}

#[derive(Default)]
struct Moved {
    histogram: BTreeMap<i64, usize>,
}

fn compare_logs(old_text: &str, new_text: &str, report: &mut String) -> usize {
    use std::fmt::Write;
    let (old, new) = (keyed(old_text), keyed(new_text));
    let (old_blocks, new_blocks) = (blocks(old_text), blocks(new_text));
    let mut violations: Vec<String> = Vec::new();
    let mut by_kind: BTreeMap<&str, Moved> = BTreeMap::new();
    let mut value_moves: BTreeMap<&str, (usize, f64)> = BTreeMap::new();
    let mut max_beat_residual = 0f64;
    let mut moved_blocks = 0;
    for (id, a) in &old {
        let Some(b) = new.get(id) else {
            violations.push(format!("missing in the new log: {} #{}", id.0, id.1));
            continue;
        };
        if let (Some(a_off), Some(b_off)) = (a.off, b.off) {
            let mut shift = song_frame(b, &new_blocks, true) - song_frame(a, &old_blocks, false);
            // A lane's controller values are sampled once per block, at its first frame: they
            // sit on the block grid, so judge them against where the grid moved.
            if matches!(a.kind, "cc" | "pitch_bend") {
                if let (Some(x), Some(y)) = (old_blocks.get(&a.block), new_blocks.get(&b.block)) {
                    shift -= y.base - x.base;
                }
            }
            count(&mut by_kind, a.kind, shift);
            if b.block != a.block {
                moved_blocks += 1;
            }
            if !(0..=1).contains(&shift) {
                violations.push(format!(
                    "{} {} #{} moved {shift:+} frames in the song (b{} +{} -> b{} +{})",
                    a.kind, id.0, id.1, a.block, a_off, b.block, b_off
                ));
            }
        }
        // Playhead, wrap and position lines say where the block grid sits in the song; they
        // are judged below as a series, not one by one.
        if !matches!(a.kind, "playhead" | "wrap" | "position") {
            for ((name, x), (_, y)) in a.positions.iter().zip(&b.positions) {
                count(&mut by_kind, a.kind, y - x);
                if !(0..=1).contains(&(y - x)) {
                    violations.push(format!(
                        "{} {} #{}: {name} {x} -> {y} ({:+})",
                        a.kind,
                        id.0,
                        id.1,
                        y - x
                    ));
                }
            }
        }
        for ((name, x), (_, y)) in a.lengths.iter().zip(&b.lengths) {
            if (-1..=1).contains(&(y - x)) {
                if y != x {
                    count(&mut by_kind, "clip lengths", y - x);
                }
            } else {
                violations.push(format!(
                    "{} {} #{}: {name} {x} -> {y} ({:+})",
                    a.kind,
                    id.0,
                    id.1,
                    y - x
                ));
            }
        }
        if a.exact != b.exact && !matches!(a.kind, "playhead" | "wrap") {
            violations.push(format!(
                "{} {} #{}: '{}' -> '{}'",
                a.kind, id.0, id.1, a.exact, b.exact
            ));
        }
        if let (Some(x), Some(y)) = (a.value, b.value) {
            if x != y {
                let e = value_moves.entry(a.kind).or_default();
                e.0 += 1;
                e.1 = e.1.max((y - x).abs());
            }
        }
        if let (Some(x), Some(y), Some(ba), Some(bb)) = (
            a.beats,
            b.beats,
            old_blocks.get(&a.block),
            new_blocks.get(&b.block),
        ) {
            // The beat moves with the playhead and by nothing else.
            let moved = crate::time::beat_at_frame(
                (bb.base - ba.base) as f64,
                ba.tempo as f64,
                RATE as f64,
            );
            max_beat_residual = max_beat_residual.max((y - x - moved).abs());
        }
    }
    for id in new.keys().filter(|id| !old.contains_key(*id)) {
        violations.push(format!("new in the new log: {} #{}", id.0, id.1));
    }
    // The grid: block by block, the song position the block starts at, new minus old. It may
    // step only where a lap ends (by a frame: the loop's two ends round independently) or the
    // tempo changes (the playhead is rescaled by the ratio), never in between.
    let mut grid: BTreeMap<i64, usize> = BTreeMap::new();
    let (mut last_shift, mut wrap_steps, mut tempo_steps) = (0i64, 0, 0);
    let mut prev_tempo = 0f32;
    for (block, o) in &old_blocks {
        let Some(n) = new_blocks.get(block) else {
            continue;
        };
        let shift = n.base - o.base;
        *grid.entry(shift).or_default() += 1;
        let step = shift - last_shift;
        let tempo_change = prev_tempo != 0.0 && o.tempo != prev_tempo;
        let wrapped = |b: &Block| b.after.is_some_and(|a| a != b.base + b.frames);
        let allowed = if wrapped(o) || tempo_change { 2 } else { 0 };
        let previous_wrapped = old_blocks.get(&block.wrapping_sub(1)).is_some_and(wrapped);
        let allowed = if previous_wrapped {
            allowed.max(1)
        } else {
            allowed
        };
        if step != 0 {
            if wrapped(o) || previous_wrapped {
                wrap_steps += 1;
            } else if tempo_change {
                tempo_steps += 1;
            }
        }
        if step.abs() > allowed || (step != 0 && !(wrapped(o) || previous_wrapped || tempo_change))
        {
            violations.push(format!(
                "b{block}: the grid steps {step:+} where nothing moves it"
            ));
        }
        last_shift = shift;
        prev_tempo = o.tempo;
    }
    writeln!(report, "  events: {} old, {} new", old.len(), new.len()).unwrap();
    for (kind, moved) in &by_kind {
        let hist: Vec<String> = moved
            .histogram
            .iter()
            .map(|(shift, n)| format!("{shift:+}: {n}"))
            .collect();
        writeln!(report, "  {kind} (frames in the song): {}", hist.join(", ")).unwrap();
    }
    if moved_blocks > 0 {
        writeln!(
            report,
            "  events that sound in another block of the output: {moved_blocks}"
        )
        .unwrap();
    }
    for (kind, (n, max)) in &value_moves {
        writeln!(
            report,
            "  {kind} values changed: {n}, largest change {max:e}"
        )
        .unwrap();
    }
    let grid: Vec<String> = grid.iter().map(|(s, n)| format!("{s:+}: {n}")).collect();
    writeln!(
        report,
        "  block grid against the song (blocks by shift): {}; steps at laps {wrap_steps}, \
         at tempo changes {tempo_steps}; beats follow the playhead to {max_beat_residual:e}",
        grid.join(", ")
    )
    .unwrap();
    writeln!(report, "  violations of the rule: {}", violations.len()).unwrap();
    for v in violations.iter().take(40) {
        writeln!(report, "    {v}").unwrap();
    }
    violations.len()
}

/// The samples of a 32-bit float WAV's data chunk.
fn read_float_wav(path: &std::path::Path) -> Vec<f32> {
    let bytes = std::fs::read(path).unwrap();
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        if &bytes[at..at + 4] == b"data" {
            let end = (at + 8 + size).min(bytes.len());
            return bytes[at + 8..end]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f32::from_le_bytes(*c))
                .collect();
        }
        at += 8 + size + (size & 1);
    }
    panic!("no data chunk in {}", path.display());
}

fn compare_audio(old: &[f32], new: &[f32], report: &mut String) {
    use std::fmt::Write;
    let n = old.len().min(new.len());
    let mut differing = 0usize;
    let (mut max_diff, mut energy_old, mut energy_diff) = (0f64, 0f64, 0f64);
    let mut first = None;
    for i in 0..n {
        let d = (new[i] - old[i]) as f64;
        energy_old += (old[i] as f64).powi(2);
        if d != 0.0 {
            differing += 1;
            first.get_or_insert(i / 2);
            max_diff = max_diff.max(d.abs());
            energy_diff += d * d;
        }
    }
    writeln!(
        report,
        "  audio: {} of {n} samples differ ({:.3} %), largest |diff| {max_diff:e}, \
         diff RMS {:.2} dB below the signal{}{}",
        differing,
        differing as f64 * 100.0 / n.max(1) as f64,
        if energy_diff > 0.0 {
            10.0 * (energy_old / energy_diff).log10()
        } else {
            f64::INFINITY
        },
        first.map_or(String::new(), |f| format!(", first at frame {f}")),
        if old.len() != new.len() {
            format!(", LENGTHS DIFFER {} vs {}", old.len(), new.len())
        } else {
            String::new()
        },
    )
    .unwrap();
}

#[test]
#[ignore = "needs a baseline written by write_time_gate_logs: SLIMPHONIC_TIME_GATE_BASELINE=<dir>"]
fn compare_time_gate_logs() {
    let dir = std::path::PathBuf::from(
        std::env::var_os("SLIMPHONIC_TIME_GATE_BASELINE").expect("SLIMPHONIC_TIME_GATE_BASELINE"),
    );
    let mut report = String::from("Time gate difference report\n");
    let mut violations = 0;
    for (i, name) in NAMES.iter().enumerate() {
        for (parallel, tag) in [(false, "serial"), (true, "parallel")] {
            use std::fmt::Write;
            let stem = format!("{name}_{tag}");
            writeln!(report, "\n{stem}").unwrap();
            let outcome = run(i, parallel);
            let old_log = std::fs::read_to_string(dir.join(format!("{stem}.log"))).unwrap();
            violations += compare_logs(&old_log, &log_text(&outcome.events), &mut report);
            let old_audio = read_float_wav(&dir.join(format!("{stem}.wav")));
            compare_audio(&old_audio, &outcome.audio, &mut report);
            writeln!(
                report,
                "  new hashes: events {:#018x}, audio {:#018x}",
                events_hash(&outcome.events),
                audio_hash(&outcome.audio)
            )
            .unwrap();
        }
    }
    eprintln!("{report}");
    assert_eq!(violations, 0, "the new frames break the rounding rule");
}
