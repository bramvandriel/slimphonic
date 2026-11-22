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

/// `A0v1.flac`, `C#4v16.flac`, `Cs4v3.wav`, `Db4v3.wav`: the root and 0-based layer a source
/// file holds. Release noises (`rel*`), `harm*` and pedal files do not fit and are `None`.
pub fn parse_note_file(file_name: &str) -> Option<(u8, u32)> {
    let path = Path::new(file_name);
    if !audio_decode::has_audio_extension(path) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let mut chars = stem.chars();
    let pitch_class: i32 = match chars.next()? {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let (accidental, rest) = match rest.chars().next()? {
        '#' | 's' => (1, &rest[1..]),
        'b' => (-1, &rest[1..]),
        _ => (0, rest),
    };
    let (octave, layer) = rest.split_once('v')?;
    let octave: i32 = octave.parse().ok()?;
    let layer: u32 = layer.parse().ok()?;
    let midi = 12 * (octave + 1) + pitch_class + accidental;
    u8::try_from(midi)
        .ok()
        .filter(|m| *m < 128)
        .zip(layer.checked_sub(1))
}

/// Every note file in `dir`, by root then layer. The folder is only read.
pub fn scan_source(dir: &Path) -> Result<Vec<SourceNote>, String> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("source folder {}: {e}", dir.display()))?;
    let mut notes: Vec<SourceNote> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let (midi, layer) = parse_note_file(e.file_name().to_str()?)?;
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

/// The `count` layers whose levels are nearest to `count` even steps between the quietest and
/// the loudest, ascending. `levels_db[i]` is layer `i`'s 0-200 ms level; a layer is chosen once.
pub fn choose_layers(levels_db: &[f32], count: usize) -> Result<Vec<usize>, String> {
    if levels_db.len() < count || count == 0 {
        return Err(format!(
            "asked for {count} layers, the source has {} layers",
            levels_db.len()
        ));
    }
    let lo = levels_db.iter().copied().fold(f32::INFINITY, f32::min);
    let hi = levels_db.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut chosen: Vec<usize> = Vec::new();
    for step in 0..count {
        let target = if count == 1 {
            hi
        } else {
            lo + (hi - lo) * step as f32 / (count - 1) as f32
        };
        let nearest = (0..levels_db.len())
            .filter(|i| !chosen.contains(i))
            .min_by(|&a, &b| {
                (levels_db[a] - target)
                    .abs()
                    .total_cmp(&(levels_db[b] - target).abs())
            })
            .expect("at least `count` layers remain");
        chosen.push(nearest);
    }
    chosen.sort_unstable();
    Ok(chosen)
}
