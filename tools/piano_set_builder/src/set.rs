//! Builds one sound set: levels, layer choice, cut, encode, manifest.

use crate::cli::{check_out, check_source, Args};
use crate::cut::{self, pre_roll_frames};
use crate::encode::encode;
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
}

/// The set's name: the `id` of the `sources.json` entry whose `dir` is the folder's name.
fn set_name(source: &std::path::Path) -> Result<String, String> {
    let entries: Vec<SourceEntry> =
        serde_json::from_str(SOURCES).map_err(|e| format!("sources.json: {e}"))?;
    let dir = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    entries
        .into_iter()
        .find(|e| e.dir == dir)
        .map(|e| e.id)
        .ok_or_else(|| {
            format!("source folder `{dir}` is not in sources.json: add its identity there first")
        })
}

fn decode(note: &SourceNote) -> Result<audio_decode::DecodedAudio, String> {
    audio_decode::decode_mono_or_stereo(&note.path)
        .map_err(|e| format!("{}: {e}", note.path.display()))
}

/// Builds the set into `args.out` and returns the manifest it wrote.
pub fn build(args: &Args) -> Result<Manifest, String> {
    check_source(&args.source)?;
    check_out(&args.out, args.allow_in_repo)?;
    let name = set_name(&args.source)?;
    let notes = scan_source(&args.source)?;

    // Each source layer's level: the mean over its roots of the 0-200 ms level.
    let mut sums: BTreeMap<u32, (f32, u32)> = BTreeMap::new();
    for note in &notes {
        let d = decode(note)?;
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
        for (i, layer) in layers.iter().enumerate() {
            let note = notes
                .iter()
                .find(|n| n.midi == midi && n.layer == layer.source_layer)
                .ok_or(format!(
                    "root {midi} has no file for source layer {}",
                    layer.source_layer
                ))?;
            let d = decode(note)?;
            if *format.get_or_insert((d.sample_rate, d.channels)) != (d.sample_rate, d.channels) {
                return Err(format!(
                    "{}: rate or channels differ from the rest",
                    note.path.display()
                ));
            }
            let cut = cut::cut(&d.samples, d.channels, d.sample_rate, args.length, midi)
                .map_err(|e| format!("{}: {e}", note.path.display()))?;
            let stem = args.out.join(format!("m{midi:03}_l{i}"));
            let file = encode(&stem, args.codec, d.channels, d.sample_rate, &cut)?;
            samples.push(Sample {
                file,
                frames: (cut.len() / usize::from(d.channels)) as u64,
                // T2 measures the make-up gain, the loop and the decay.
                gain: 1.0,
                loop_points: None,
                decay: None,
            });
        }
        // T2 measures the tuning (B1's pitch rule).
        roots.push(Root {
            midi,
            cents: 0.0,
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
    Ok(manifest)
}
