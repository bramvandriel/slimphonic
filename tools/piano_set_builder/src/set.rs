//! Builds one sound set: levels, layer choice, cut, encode, manifest.

use crate::cli::{check_out, check_source, Args};
use crate::cut::{self, pre_roll_frames};
use crate::encode::encode;
use crate::loops::{find_loop, flatten};
use crate::measure::{fit_decay, normalise_peak, root_cents, Cents};
use crate::select::{choose_layers, scan_source, SourceNote};
use piano_core::manifest::{Layer, Manifest, Root, Sample, VERSION};
use serde::Deserialize;
use std::collections::BTreeMap;

/// The identity of each source the tool knows; a source folder is matched by its name.
const SOURCES: &str = include_str!("../sources.json");

#[derive(Deserialize)]
struct SourceEntry {
    id: String,
    dir: String,
    /// Where the note files sit inside the source folder, when not in the folder itself.
    notes_dir: Option<String>,
    /// The rate the set is built at. A source whose files declare other rates (Accurate-
    /// Salamander writes each root's tuning into its file's rate, 40.4-57 kHz) is resampled to
    /// it, which keeps the pitch the declared rate means.
    sample_rate: Option<u32>,
}

/// The set's name and the folder of its note files: the `id` of the `sources.json` entry whose
/// `dir` is the source folder's name, and the folder's `notes_dir` inside it.
fn identify(source: &std::path::Path) -> Result<(String, std::path::PathBuf, Option<u32>), String> {
    let entries: Vec<SourceEntry> =
        serde_json::from_str(SOURCES).map_err(|e| format!("sources.json: {e}"))?;
    let dir = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    entries
        .into_iter()
        .find(|e| e.dir == dir)
        .map(|e| {
            let notes = e.notes_dir.map_or(source.to_path_buf(), |d| source.join(d));
            (e.id, notes, e.sample_rate)
        })
        .ok_or_else(|| {
            format!("source folder `{dir}` is not in sources.json: add its identity there first")
        })
}

fn file_name(note: &SourceNote) -> String {
    note.path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

pub(crate) fn decode(
    note: &SourceNote,
    rate: Option<u32>,
) -> Result<audio_decode::DecodedAudio, String> {
    let mut d = audio_decode::decode_mono_or_stereo(&note.path)
        .map_err(|e| format!("{}: {e}", note.path.display()))?;
    if let Some(rate) = rate.filter(|r| *r != d.sample_rate) {
        d.samples =
            resampling::batch::convert(usize::from(d.channels), d.sample_rate, rate, &d.samples);
        d.sample_rate = rate;
    }
    Ok(d)
}

/// The median of the readings (the lower middle for an even count).
fn median(mut v: Vec<f32>) -> Option<f32> {
    v.sort_by(f32::total_cmp);
    v.get(v.len().saturating_sub(1) / 2).copied()
}

/// Builds the set into `args.out`; returns the manifest it wrote and one line for everything
/// the measuring could not do (a note built without a loop or decay, a tuning not stored).
pub fn build(args: &Args) -> Result<(Manifest, Vec<String>), String> {
    check_source(&args.source)?;
    check_out(&args.out, args.allow_in_repo)?;
    let (name, notes_dir, target_rate) = identify(&args.source)?;
    let notes = scan_source(&notes_dir)?;
    let mut log: Vec<String> = Vec::new();

    // Each source layer's level: the mean over its roots of the 0-200 ms level.
    let mut sums: BTreeMap<u32, (f32, u32)> = BTreeMap::new();
    for note in &notes {
        let d = decode(note, target_rate)?;
        let db = cut::level_db(&d.samples, d.channels, d.sample_rate)
            .map_err(|e| format!("{}: {e}", note.path.display()))?;
        let entry = sums.entry(note.layer).or_default();
        *entry = (entry.0 + db, entry.1 + 1);
    }
    let source_layers: Vec<u32> = sums.keys().copied().collect();
    let levels: Vec<f32> = sums.values().map(|(sum, n)| sum / *n as f32).collect();
    let chosen = choose_layers(&levels, args.layers)?;
    let layers: Vec<Layer> = chosen
        .iter()
        .enumerate()
        .map(|(i, &c)| Layer {
            source_layer: source_layers[c],
            level_db: levels[c],
            velocity_max: (127.0 * (i + 1) as f32 / chosen.len() as f32).round() as u8,
        })
        .collect();

    std::fs::create_dir_all(&args.out).map_err(|e| format!("{}: {e}", args.out.display()))?;
    let mut format: Option<(u32, u16)> = None;
    let mut roots: Vec<Root> = Vec::new();
    for midi in notes
        .iter()
        .map(|n| n.midi)
        .collect::<std::collections::BTreeSet<_>>()
    {
        let mut samples = Vec::new();
        let (mut readings, mut stored) = (Vec::new(), Vec::new());
        for (i, layer) in layers.iter().enumerate() {
            let note = notes
                .iter()
                .find(|n| n.midi == midi && n.layer == layer.source_layer)
                .ok_or(format!(
                    "root {midi} has no file for source layer {}",
                    layer.source_layer
                ))?;
            let d = decode(note, target_rate)?;
            if *format.get_or_insert((d.sample_rate, d.channels)) != (d.sample_rate, d.channels) {
                return Err(format!(
                    "{}: rate or channels differ from the rest",
                    note.path.display()
                ));
            }
            let ch = usize::from(d.channels);
            let fail = |e: String| format!("{}: {e}", note.path.display());
            let mut cut =
                cut::cut(&d.samples, d.channels, d.sample_rate, args.length, midi).map_err(fail)?;
            let stem = args.out.join(format!("m{midi:03}_l{i}"));
            let label = format!("m{midi:03}_l{i} ({})", file_name(note));

            // Measure on what the plugin will decode: the tool's own file, read back.
            let file = encode(&stem, args.codec, d.channels, d.sample_rate, &cut)?;
            let back = audio_decode::decode_mono_or_stereo(&args.out.join(&file))
                .map_err(|e| format!("{label}: {e}"))?;
            if back.samples.len() != cut.len() {
                return Err(format!(
                    "{label}: decoded {} frames, encoded {}",
                    back.samples.len() / ch,
                    cut.len() / ch
                ));
            }
            let heard = onsets::mono_of(&back.samples, ch);
            let pre = pre_roll_frames(d.sample_rate);
            match root_cents(&heard, d.sample_rate, midi) {
                Cents::Measured(c) => readings.push(c),
                Cents::Unmeasured(c) => {
                    stored.push(format!("{label}: tuning read {c:?}, not stored"))
                }
            }
            let upstream = onsets::mono_of(&d.samples, ch);
            let onset = cut::onset_frame(&d.samples, ch, d.sample_rate).unwrap_or(0);
            let decay = fit_decay(&upstream, d.sample_rate, onset)
                .map_err(|e| log.push(format!("{label}: no decay, built without a loop: {e}")))
                .ok();
            let lp = decay.and_then(|_| {
                find_loop(&heard, d.sample_rate, pre, midi)
                    .map_err(|e| log.push(format!("{label}: built without a loop: {e}")))
                    .ok()
            });
            if let (Some(lp), Some(decay)) = (lp, &decay) {
                flatten(&mut cut, d.channels, d.sample_rate, pre, lp, decay);
                cut.truncate(lp.end as usize * ch);
            }
            let gain = normalise_peak(&mut cut).map_err(|e| format!("{label}: {e}"))?;
            let file = encode(&stem, args.codec, d.channels, d.sample_rate, &cut)?;
            samples.push(Sample {
                file,
                frames: (cut.len() / ch) as u64,
                gain,
                loop_points: lp,
                decay,
            });
        }
        log.extend(stored);
        roots.push(Root {
            midi,
            cents: median(readings).unwrap_or(0.0),
            samples,
        });
    }
    let (sample_rate, channels) = format.ok_or("the source holds no notes")?;
    let manifest = Manifest {
        version: VERSION,
        name,
        sample_rate,
        channels,
        codec: args.codec.name().to_string(),
        pre_roll_frames: pre_roll_frames(sample_rate) as u32,
        layers,
        roots,
    };
    manifest.write(&args.out.join("manifest.json"))?;
    Ok((manifest, log))
}
