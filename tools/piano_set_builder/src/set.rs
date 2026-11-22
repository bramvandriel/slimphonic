//! Builds one sound set: identifies the source, then the reader its kind names builds it
//! (sampled notes with an SFZ here, the mda ePiano data in `mda.rs`).

use crate::cli::{check_out, check_source, Args};
use crate::cut::{self, pre_roll_frames};
use crate::encode::encode;
use crate::loops::{find_loop, flatten};
use crate::mda;
use crate::measure::{fit_decay, normalise_peak, root_cents, Cents};
use crate::noises;
use crate::select::{choose_layers, layer_ranges, read_level_factors, scan_source, SourceNote};
use crate::tail::{splice_tail, tail_db, TAIL_EXCESS_DB};
use piano_core::manifest::{Layer, Manifest, Root, Sample, VERSION};
use serde::Deserialize;

/// The identity of each source the tool knows; a source folder is matched by its name.
const SOURCES: &str = include_str!("../sources.json");

/// How the source's notes are read.
#[derive(Deserialize, Default, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    /// Note files named by key and layer, with an SFZ (the grand).
    #[default]
    Sfz,
    /// The mda ePiano header: one sample array and a keygroup table.
    Mda,
}

#[derive(Deserialize)]
pub(crate) struct SourceEntry {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) kind: Kind,
    /// The keygroup table of a `Kind::Mda` source.
    pub(crate) mda: Option<mda::Table>,
    dir: String,
    /// Where the note files sit inside the source folder, when not in the folder itself.
    notes_dir: Option<String>,
    /// The rate the set is built at. A source whose files declare other rates (Accurate-
    /// Salamander writes each root's tuning into its file's rate, 40.4-57 kHz) is resampled to
    /// it, which keeps the pitch the declared rate means.
    sample_rate: Option<u32>,
    /// The source's SFZ, inside the source folder: its velocity ranges say which layers are which.
    sfz: Option<String>,
    /// The author's equalising gains per file, inside the source folder, when the source's files
    /// were level-equalised; without it the files' levels are taken as recorded.
    level_factors: Option<String>,
}

struct Identity {
    name: String,
    kind: Kind,
    mda: Option<mda::Table>,
    notes_dir: std::path::PathBuf,
    sample_rate: Option<u32>,
    sfz: Option<std::path::PathBuf>,
    level_factors: Option<std::path::PathBuf>,
}

/// The `sources.json` entries.
pub(crate) fn entries() -> Result<Vec<SourceEntry>, String> {
    serde_json::from_str(SOURCES).map_err(|e| format!("sources.json: {e}"))
}

/// The set's identity: the `sources.json` entry whose `dir` is the source folder's name.
fn identify(source: &std::path::Path) -> Result<Identity, String> {
    let dir = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    entries()?
        .into_iter()
        .find(|e| e.dir == dir)
        .map(|e| Identity {
            name: e.id,
            kind: e.kind,
            mda: e.mda,
            notes_dir: e.notes_dir.map_or(source.to_path_buf(), |d| source.join(d)),
            sample_rate: e.sample_rate,
            sfz: e.sfz.map(|f| source.join(f)),
            level_factors: e.level_factors.map(|f| source.join(f)),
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
    decode_file(&note.path, rate)
}

/// A source file decoded, resampled to `rate` when it declares another.
pub(crate) fn decode_file(
    path: &std::path::Path,
    rate: Option<u32>,
) -> Result<audio_decode::DecodedAudio, String> {
    let mut d = audio_decode::decode_mono_or_stereo(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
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
    let id = identify(&args.source)?;
    match id.kind {
        Kind::Sfz => {
            if args.borrow_noises.is_some() {
                return Err("--borrow-noises: a sampled source brings its own noises".into());
            }
            build_sfz(args, id)
        }
        Kind::Mda => {
            let table = id
                .mda
                .as_ref()
                .ok_or("sources.json: an mda source needs `mda`")?;
            mda::build(args, id.name.clone(), table)
        }
    }
}

/// The softest layer's tail where it is noise: at a root whose tail sits over `TAIL_EXCESS_DB`
/// above the next layer's, the tail is the next layer's (see `tail.rs`).
fn splice_noisy_tail(
    d: &mut audio_decode::DecodedAudio,
    soft: &SourceNote,
    next: &SourceNote,
    rate: Option<u32>,
    log: &mut Vec<String>,
) -> Result<(), String> {
    let n = decode(next, rate)?;
    let Some(excess) = tail_db(&d.samples, d.channels, d.sample_rate)
        .zip(tail_db(&n.samples, n.channels, n.sample_rate))
        .map(|(soft, next)| soft - next)
        .filter(|e| *e > TAIL_EXCESS_DB)
    else {
        return Ok(());
    };
    let ch = usize::from(d.channels);
    let (soft_onset, next_onset) = (
        cut::onset_frame(&d.samples, ch, d.sample_rate),
        cut::onset_frame(&n.samples, ch, n.sample_rate),
    );
    let spliced = match soft_onset.zip(next_onset) {
        Some((a, b)) => splice_tail(&mut d.samples, a, &n.samples, b, ch, d.sample_rate),
        None => false,
    };
    log.push(if spliced {
        format!(
            "{}: tail {excess:.1} dB louder than {}'s, taken from it after 0.4 s",
            file_name(soft),
            file_name(next)
        )
    } else {
        format!(
            "{}: tail {excess:.1} dB too loud, could not be replaced",
            file_name(soft)
        )
    });
    Ok(())
}

fn build_sfz(args: &Args, id: Identity) -> Result<(Manifest, Vec<String>), String> {
    let target_rate = id.sample_rate;
    let notes = scan_source(&id.notes_dir)?;
    let sfz = id
        .sfz
        .as_deref()
        .ok_or("sources.json: a sampled source needs `sfz`")?;
    let ranges = layer_ranges(sfz, &notes)?;
    let factors = id
        .level_factors
        .as_deref()
        .map(read_level_factors)
        .transpose()?;
    let mut log: Vec<String> = Vec::new();

    let mut layers: Vec<Layer> = choose_layers(&ranges, args.layers())?
        .into_iter()
        .map(|c| Layer {
            source_layer: ranges[c].layer,
            level_db: 0.0,
            velocity_centre: ranges[c].centre(),
        })
        .collect();
    // Each kept layer's true level: the mean over its roots of the 0-200 ms level, less the
    // author's equalising gain where the source has one.
    let mut level_sums = vec![(0.0f32, 0u32); layers.len()];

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
            let mut d = decode(note, target_rate)?;
            if *format.get_or_insert((d.sample_rate, d.channels)) != (d.sample_rate, d.channels) {
                return Err(format!(
                    "{}: rate or channels differ from the rest",
                    note.path.display()
                ));
            }
            let ch = usize::from(d.channels);
            if i == 0 {
                if let Some(next) = notes
                    .iter()
                    .find(|n| n.midi == midi && n.layer == ranges[1].layer)
                {
                    splice_noisy_tail(&mut d, note, next, target_rate, &mut log)?;
                }
            }
            let equalised = cut::level_db(&d.samples, d.channels, d.sample_rate)
                .map_err(|e| format!("{}: {e}", note.path.display()))?;
            let factor = match &factors {
                None => 0.0,
                Some(table) => table
                    .get(&midi)
                    .and_then(|row| row.get(layer.source_layer as usize))
                    .copied()
                    .ok_or(format!(
                        "level factors have no entry for root {midi}, layer {}",
                        layer.source_layer + 1
                    ))?,
            };
            level_sums[i] = (level_sums[i].0 + equalised - factor, level_sums[i].1 + 1);
            let fail = |e: String| format!("{}: {e}", note.path.display());
            let mut cut = cut::cut(&d.samples, d.channels, d.sample_rate, args.length(), midi)
                .map_err(fail)?;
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
    for (layer, (sum, n)) in layers.iter_mut().zip(level_sums) {
        layer.level_db = sum / n.max(1) as f32;
    }
    let (sample_rate, channels) = format.ok_or("the source holds no notes")?;
    let keys: Vec<u8> = roots.iter().map(|r| r.midi).collect();
    let noises = match noises::build(
        sfz,
        &id.notes_dir,
        &keys,
        &args.out,
        args.codec,
        sample_rate,
    )? {
        Some(built) => {
            log.extend(built.log.into_iter().map(|l| format!("noise {l}")));
            Some(built.noises)
        }
        None => {
            log.push("the SFZ has no noise regions: the set is built without noises".into());
            None
        }
    };
    let manifest = Manifest {
        version: VERSION,
        name: id.name,
        sample_rate,
        channels,
        codec: args.codec.name().to_string(),
        pre_roll_frames: pre_roll_frames(sample_rate) as u32,
        layers,
        roots,
        noises,
    };
    manifest.write(&args.out.join("manifest.json"))?;
    Ok((manifest, log))
}
