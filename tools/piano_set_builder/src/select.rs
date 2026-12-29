//! Which of the source's layers and roots the set keeps.

use std::path::{Path, PathBuf};

/// One file of the source: a recorded key at one velocity layer.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceNote {
    pub midi: u8,
    /// 0-based; the source names its layers from 1.
    pub layer: u32,
    pub path: PathBuf,
}

/// `021_A0v01.flac`, `075_D#5v16.flac`: the root (the leading MIDI number) and the 0-based
/// layer a source file holds. Release noises (`rel*`), `harm*` and pedal files do not fit and
/// are `None`.
pub fn parse_note_file(file_name: &str) -> Option<(u8, u32)> {
    let path = Path::new(file_name);
    if !audio_decode::has_audio_extension(path) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let (midi, name) = stem.split_once('_')?;
    if midi.len() != 3 || !name.starts_with(|c: char| ('A'..='G').contains(&c)) {
        return None;
    }
    let layer: u32 = name.rsplit_once('v')?.1.parse().ok()?;
    midi.parse::<u8>()
        .ok()
        .filter(|m| *m < 128)
        .zip(layer.checked_sub(1))
}

/// How a note file's name is read: a pattern of literal text with `{layer}` (1-based digits)
/// and `{note}` (`A0`, `C#3`, `As0`, `A-1`: letter, `#` or `s` for a sharp, octave) placeholders.
/// `octave_offset` is how many octaves the source's numbering runs above the standard one
/// where C4 is MIDI 60. Returns the key, and the 0-based layer when the pattern has `{layer}`.
pub fn parse_named_file(
    pattern: &str,
    octave_offset: i32,
    file_name: &str,
) -> Option<(u8, Option<u32>)> {
    let (mut rest, mut pat, mut midi, mut layer) = (file_name, pattern, None, None);
    while !pat.is_empty() {
        if let Some(after) = pat.strip_prefix("{layer}") {
            let n = rest.bytes().take_while(u8::is_ascii_digit).count();
            layer = Some(rest[..n].parse::<u32>().ok()?.checked_sub(1)?);
            (rest, pat) = (&rest[n..], after);
        } else if let Some(after) = pat.strip_prefix("{note}") {
            let (key, n) = parse_note_name(rest, octave_offset)?;
            midi = Some(key);
            (rest, pat) = (&rest[n..], after);
        } else {
            let end = pat.find('{').unwrap_or(pat.len());
            rest = rest.strip_prefix(&pat[..end])?;
            pat = &pat[end..];
        }
    }
    rest.is_empty().then_some(())?;
    Some((midi?, layer))
}

/// The key a leading note name stands for and the bytes it took.
fn parse_note_name(text: &str, octave_offset: i32) -> Option<(u8, usize)> {
    let bytes = text.as_bytes();
    let pitch_class = match *bytes.first()? {
        b'C' => 0,
        b'D' => 2,
        b'E' => 4,
        b'F' => 5,
        b'G' => 7,
        b'A' => 9,
        b'B' => 11,
        _ => return None,
    };
    let sharp = usize::from(matches!(bytes.get(1), Some(b'#' | b's')));
    let start = 1 + sharp;
    let negative = usize::from(bytes.get(start) == Some(&b'-'));
    let digits = bytes[start + negative..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    let end = start + negative + digits;
    let octave: i32 = text[start..end].parse().ok()?;
    let key = 12 * (octave + 1 + octave_offset) + pitch_class + sharp as i32;
    u8::try_from(key).ok().filter(|k| *k < 128).zip(Some(end))
}

/// Every note file in `dir`, by root then layer. The folder is only read.
pub fn scan_source(dir: &Path) -> Result<Vec<SourceNote>, String> {
    scan_with(dir, parse_note_file)
}

/// Every file in `dir` the pattern reads as a note, by root then layer (a pattern with no
/// `{layer}` is a one-layer source: layer 0).
pub fn scan_named(
    dir: &Path,
    pattern: &str,
    octave_offset: i32,
) -> Result<Vec<SourceNote>, String> {
    scan_with(dir, |name| {
        parse_named_file(pattern, octave_offset, name).map(|(m, l)| (m, l.unwrap_or(0)))
    })
}

fn scan_with(
    dir: &Path,
    parse: impl Fn(&str) -> Option<(u8, u32)>,
) -> Result<Vec<SourceNote>, String> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("source folder {}: {e}", dir.display()))?;
    let mut notes: Vec<SourceNote> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let (midi, layer) = parse(e.file_name().to_str()?)?;
            Some(SourceNote {
                midi,
                layer,
                path: e.path(),
            })
        })
        .collect();
    notes.sort_by_key(|n| (n.midi, n.layer));
    if notes.is_empty() {
        return Err(format!(
            "source folder {} holds no note files",
            dir.display()
        ));
    }
    Ok(notes)
}

/// The velocity range the source's SFZ gives one source layer, inclusive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VelocityRange {
    pub layer: u32,
    pub lo: u8,
    pub hi: u8,
}

impl VelocityRange {
    /// The velocity the layer stands for: the middle of its range, rounded up.
    pub fn centre(&self) -> u8 {
        (u16::from(self.lo) + u16::from(self.hi)).div_ceil(2) as u8
    }
}

/// The velocity range of every source layer, ascending, read off the SFZ's note regions (those
/// that play on a note-on with every controller at its starting value: the pedal-resonance
/// copies of the same files sit behind CC64 and are skipped). Every note file the SFZ names must be among
/// `notes`, and a layer's regions must all give one range.
pub fn layer_ranges(sfz_path: &Path, notes: &[SourceNote]) -> Result<Vec<VelocityRange>, String> {
    let sfz = sfz::parse_file(sfz_path).map_err(|e| format!("SFZ {}: {e}", sfz_path.display()))?;
    let mut ranges: std::collections::BTreeMap<u32, (u8, u8)> = Default::default();
    for region in &sfz.regions {
        let name = region.sample.rsplit(['/', '\\']).next().unwrap_or_default();
        let Some((_, layer)) = parse_note_file(name) else {
            continue;
        };
        use sfz::Trigger::{Release, ReleaseKey};
        let plays_on_note_on = !matches!(region.trigger, Release | ReleaseKey)
            && region.plays_at_start()
            && region
                .cc_ranges
                .iter()
                .all(|r| (r.lo..=r.hi).contains(&f32::from(sfz.cc_default(r.cc))));
        if !plays_on_note_on {
            continue;
        }
        if !notes
            .iter()
            .any(|n| n.path.file_name().is_some_and(|f| f == name))
        {
            return Err(format!(
                "SFZ {} names {name}, which the source's note folder does not hold",
                sfz_path.display()
            ));
        }
        let range = (region.lovel.max(1), region.hivel);
        if *ranges.entry(layer).or_insert(range) != range {
            return Err(format!(
                "SFZ {}: layer {} has two velocity ranges ({name} among them)",
                sfz_path.display(),
                layer + 1
            ));
        }
    }
    if ranges.is_empty() {
        return Err(format!(
            "SFZ {} has no note region for the source's files",
            sfz_path.display()
        ));
    }
    Ok(ranges
        .into_iter()
        .map(|(layer, (lo, hi))| VelocityRange { layer, lo, hi })
        .collect())
}

/// The `count` layers (indices into `ranges`, ascending) whose ranges hold `count` velocity
/// targets: the top velocity 127 and the rest spaced evenly down to the softest layer's centre,
/// so the softest and the hardest timbre are always kept and the steps are even in velocity.
/// A layer is chosen once; when two targets want one layer the nearer takes it.
pub fn choose_layers(ranges: &[VelocityRange], count: usize) -> Result<Vec<usize>, String> {
    if ranges.len() < count || count == 0 {
        return Err(format!(
            "asked for {count} layers, the source has {} layers",
            ranges.len()
        ));
    }
    let softest = f32::from(ranges[0].lo) / 2.0 + f32::from(ranges[0].hi) / 2.0;
    let target = |k: usize| match count {
        1 => 127.0,
        _ => softest + (127.0 - softest) * k as f32 / (count - 1) as f32,
    };
    // The ends first, so a middle target can never take the layer an end needs.
    let mut chosen = vec![0, ranges.len() - 1];
    chosen.truncate(count.min(2));
    for k in 1..count.saturating_sub(1) {
        let t = target(k);
        let miss = |r: &VelocityRange| (f32::from(r.lo) - t).max(t - f32::from(r.hi)).max(0.0);
        let centre = |r: &VelocityRange| (f32::from(r.lo) / 2.0 + f32::from(r.hi) / 2.0 - t).abs();
        let nearest = (0..ranges.len())
            .filter(|i| !chosen.contains(i))
            .min_by(|&a, &b| {
                miss(&ranges[a])
                    .total_cmp(&miss(&ranges[b]))
                    .then(centre(&ranges[a]).total_cmp(&centre(&ranges[b])))
            })
            .expect("at least `count` layers remain");
        chosen.push(nearest);
    }
    chosen.sort_unstable();
    Ok(chosen)
}

/// The author's per-key, per-layer equalising gain in dB, read from the source's text table
/// (`021_A0  +17.50 +12.20 ...`, one column per layer; `#` lines and `OFFSET` are skipped):
/// the true recorded level of a file is its level minus its entry.
pub fn read_level_factors(path: &Path) -> Result<std::collections::BTreeMap<u8, Vec<f32>>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("level factors {}: {e}", path.display()))?;
    let mut table = std::collections::BTreeMap::new();
    for (n, line) in text.lines().enumerate() {
        let mut words = line.split_whitespace();
        let Some(first) = words.next().filter(|w| !w.starts_with('#')) else {
            continue;
        };
        let Some(midi) = first
            .split_once('_')
            .and_then(|(m, _)| m.parse::<u8>().ok())
        else {
            continue;
        };
        let values: Result<Vec<f32>, _> = words.map(str::parse::<f32>).collect();
        let values =
            values.map_err(|e| format!("level factors {} line {}: {e}", path.display(), n + 1))?;
        table.insert(midi, values);
    }
    if table.is_empty() {
        return Err(format!("level factors {}: no rows", path.display()));
    }
    Ok(table)
}
