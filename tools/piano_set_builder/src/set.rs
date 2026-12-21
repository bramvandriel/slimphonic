//! Builds one sound set: identifies the source, then the reader its kind names builds it
//! (sampled notes with an SFZ here, the mda ePiano data in `mda.rs`).

use crate::cli::{check_out, check_source, Args};
use crate::cut::{self, pre_roll_frames};
use crate::encode::encode;
use crate::loops::{find_loop, flatten};
use crate::mda;
use crate::measure::{fit_decay, normalise_peak, root_cents, Cents};
use crate::noises;
use crate::select::{
    choose_layers, layer_ranges, read_level_factors, scan_named, scan_source, SourceNote,
    VelocityRange,
};
use crate::sustained::{self, Sustained};
use crate::tail::{splice_tail, tail_db, TAIL_EXCESS_DB};
use decibel::db_to_gain;
use piano_core::balance::write_balanced;
use piano_core::manifest::{Layer, Manifest, Root, Sample, SetKind, VERSION};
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
    /// Note files named by a pattern, the velocity ranges and the noise files given as data
    /// (no SFZ): the upright sources.
    Named,
    /// Two takes of every held note (a wind): `sustained.rs`.
    Sustained,
}

/// A `Kind::Named` source's naming and layers.
#[derive(Deserialize)]
pub(crate) struct Named {
    /// The note files' names, with `{layer}` and `{note}` (see `select::parse_named_file`).
    pattern: String,
    /// Octaves the source's note numbering runs above the standard one (C4 = MIDI 60).
    #[serde(default)]
    octave_offset: i32,
    /// The velocity range of each source layer, softest first.
    velocity_ranges: Vec<(u8, u8)>,
    noises: Option<NamedNoises>,
    /// Added to the level of the key-release and of the pedal noises this source's build uses, so
    /// they sit against its notes as the grand's do (voiced by measuring, against a v100 middle
    /// C: `real_set_mechanics_and_resonance_levels` in `crates/piano_core`).
    #[serde(default)]
    release_db: f32,
    #[serde(default)]
    pedal_db: f32,
    /// Added to the level of the notes only, not of the noises (the harpsichord's, voiced by
    /// rendering against the grand).
    #[serde(default)]
    notes_db: f32,
    /// Where a strike starts, as a share of the file's peak (`cut::onset_frame`), for a source
    /// whose notes the piano's detector misplaces.
    onset: Option<f32>,
    /// Tunings, in cents, that replace the measured ones where the measuring is known to be
    /// off (the Meta Piano's C8: its short note's strongest of three detuned strings read 7 ct
    /// over their centre, which the neighbouring roots' trend confirms).
    #[serde(default)]
    cents_override: Vec<(u8, f32)>,
}

impl Named {
    /// The tuning stored for root `midi`: the override where there is one, else `measured`.
    pub(crate) fn stored_cents(&self, midi: u8, measured: f32) -> f32 {
        self.cents_override
            .iter()
            .find(|(key, _)| *key == midi)
            .map_or(measured, |&(_, cents)| cents)
    }
}

/// Where a `Kind::Named` source keeps its noise files, relative to the source folder.
#[derive(Deserialize)]
struct NamedNoises {
    release: String,
    pedal_down_dir: Option<String>,
    pedal_up_dir: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct SourceEntry {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) kind: Kind,
    /// What the built set is, for the engine; a grand where the entry says nothing.
    set_kind: Option<SetKind>,
    /// The keygroup table of a `Kind::Mda` source.
    pub(crate) mda: Option<mda::Table>,
    /// The naming of a `Kind::Named` source.
    named: Option<Named>,
    /// The naming and takes of a `Kind::Sustained` source.
    sustained: Option<Sustained>,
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
    set_kind: SetKind,
    mda: Option<mda::Table>,
    named: Option<Named>,
    sustained: Option<Sustained>,
    source: std::path::PathBuf,
    notes_dir: std::path::PathBuf,
    sample_rate: Option<u32>,
    sfz: Option<std::path::PathBuf>,
    level_factors: Option<std::path::PathBuf>,
}

/// The `sources.json` entries.
pub(crate) fn entries() -> Result<Vec<SourceEntry>, String> {
    serde_json::from_str(SOURCES).map_err(|e| format!("sources.json: {e}"))
}

/// The set's identity: the `sources.json` entry whose `dir` ends the source folder's path (two
/// instruments' `sus` folders differ in the parent: `Trumpet/sus`); the longest `dir` wins.
fn identify(source: &std::path::Path) -> Result<Identity, String> {
    let dir = source.display().to_string();
    entries()?
        .into_iter()
        .filter(|e| source.ends_with(&e.dir))
        .max_by_key(|e| e.dir.len())
        .map(|e| Identity {
            name: e.id,
            kind: e.kind,
            set_kind: e.set_kind.unwrap_or(SetKind::Grand),
            mda: e.mda,
            named: e.named,
            sustained: e.sustained,
            source: source.to_path_buf(),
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
            if args.borrow_noises.is_some() || args.noise_source.is_some() {
                return Err(
                    "--borrow-noises, --noise-source: a sampled source brings its own noises"
                        .into(),
                );
            }
            let notes = scan_source(&id.notes_dir)?;
            let sfz = id
                .sfz
                .as_deref()
                .ok_or("sources.json: a sampled source needs `sfz`")?;
            let ranges = layer_ranges(sfz, &notes)?;
            let regions = noises::read_regions(sfz)?;
            let from = sfz.display().to_string();
            build_notes(args, &id, notes, ranges, &id.notes_dir, &regions, &from)
        }
        Kind::Named => {
            if args.borrow_noises.is_some() {
                return Err("--borrow-noises: a sampled source brings its own noises".into());
            }
            let named = id
                .named
                .as_ref()
                .ok_or("sources.json: a named source needs `named`")?;
            let notes = scan_named(&id.notes_dir, &named.pattern, named.octave_offset)?;
            let ranges = named
                .velocity_ranges
                .iter()
                .enumerate()
                .map(|(i, &(lo, hi))| VelocityRange {
                    layer: i as u32,
                    lo,
                    hi,
                })
                .collect();
            let lender;
            let (noise_base, theirs) = match &args.noise_source {
                Some(dir) => {
                    lender = identify(dir)?;
                    let theirs =
                        lender
                            .named
                            .as_ref()
                            .filter(|n| n.noises.is_some())
                            .ok_or(format!(
                                "--noise-source {}: that source names no noise files",
                                dir.display()
                            ))?;
                    (dir.as_path(), theirs)
                }
                None => (id.source.as_path(), named),
            };
            let mut regions = named_noises(noise_base, theirs)?;
            regions.voice(named.release_db, named.pedal_db);
            regions.onset = theirs.onset;
            let from = "the source's noise files";
            build_notes(args, &id, notes, ranges, noise_base, &regions, from)
        }
        Kind::Sustained => {
            let cfg = id
                .sustained
                .as_ref()
                .ok_or("sources.json: a sustained source needs `sustained`")?;
            sustained::build(args, &id.name, &id.notes_dir, id.sample_rate, cfg)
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

/// The noise files of a `Kind::Named` source under `source`; none where it names none.
fn named_noises(source: &std::path::Path, named: &Named) -> Result<noises::Regions, String> {
    match &named.noises {
        Some(n) => noises::regions_from_files(
            source,
            &n.release,
            named.octave_offset,
            n.pedal_down_dir.as_deref(),
            n.pedal_up_dir.as_deref(),
        ),
        None => Ok(Default::default()),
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
        cut::onset_frame(&d.samples, ch, d.sample_rate, None),
        cut::onset_frame(&n.samples, ch, n.sample_rate, None),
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

/// Builds a sampled set from its note files, the velocity range of each source layer and the
/// noise regions (their files lie under `noise_base`; `noise_from` names them for an error).
fn build_notes(
    args: &Args,
    id: &Identity,
    notes: Vec<SourceNote>,
    ranges: Vec<VelocityRange>,
    noise_base: &std::path::Path,
    regions: &noises::Regions,
    noise_from: &str,
) -> Result<(Manifest, Vec<String>), String> {
    let target_rate = id.sample_rate;
    let factors = id
        .level_factors
        .as_deref()
        .map(read_level_factors)
        .transpose()?;
    let mut log: Vec<String> = Vec::new();
    let share = id.named.as_ref().and_then(|n| n.onset);
    let notes_gain = db_to_gain(id.named.as_ref().map_or(0.0, |n| n.notes_db));

    let mut layers: Vec<Layer> = choose_layers(
        &ranges,
        args.layers
            .unwrap_or_else(|| args.layers().min(ranges.len())),
    )?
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
    let all_keys: std::collections::BTreeSet<u8> = notes.iter().map(|n| n.midi).collect();
    let lowest = all_keys.first().copied().unwrap_or(0);
    let step = args.root_step.map_or(1, usize::from);
    for midi in all_keys
        .iter()
        .copied()
        .filter(|m| usize::from(m - lowest) % step == 0)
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
                if let Some(next) = ranges.get(1).and_then(|next| {
                    notes
                        .iter()
                        .find(|n| n.midi == midi && n.layer == next.layer)
                }) {
                    splice_noisy_tail(&mut d, note, next, target_rate, &mut log)?;
                }
            }
            let equalised = cut::level_db(&d.samples, d.channels, d.sample_rate, share)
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
            let length = args.length();
            let mut cut = cut::cut(&d.samples, d.channels, d.sample_rate, length, midi, share)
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
            let onset = cut::onset_frame(&d.samples, ch, d.sample_rate, share).unwrap_or(0);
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
            let gain = normalise_peak(&mut cut).map_err(|e| format!("{label}: {e}"))? * notes_gain;
            let file = encode(&stem, args.codec, d.channels, d.sample_rate, &cut)?;
            samples.push(Sample::new(file, (cut.len() / ch) as u64, gain, lp, decay));
        }
        log.extend(stored);
        roots.push(Root {
            midi,
            cents: {
                let measured = median(readings).unwrap_or(0.0);
                id.named
                    .as_ref()
                    .map_or(measured, |n| n.stored_cents(midi, measured))
            },
            settled: None,
            samples,
        });
    }
    for (layer, (sum, n)) in layers.iter_mut().zip(level_sums) {
        layer.level_db = sum / n.max(1) as f32;
    }
    let (sample_rate, channels) = format.ok_or("the source holds no notes")?;
    // An SFZ source has a release noise for every root. A source of noise files has its own keys
    // (the Knight's every whole tone) and the engine plays the nearest.
    let keys: Vec<u8> = match id.kind {
        Kind::Named => regions.release.iter().map(|(key, _)| *key).collect(),
        _ => roots.iter().map(|r| r.midi).collect(),
    };
    let noises = match noises::build(
        regions,
        noise_from,
        noise_base,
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
    let mut manifest = Manifest {
        version: VERSION,
        name: id.name.clone(),
        kind: id.set_kind,
        sample_rate,
        channels,
        codec: args.codec.name().to_string(),
        pre_roll_frames: pre_roll_frames(sample_rate) as u32,
        layers,
        roots,
        noises,
    };
    write_balanced(&args.out, &mut manifest)?;
    Ok((manifest, log))
}
