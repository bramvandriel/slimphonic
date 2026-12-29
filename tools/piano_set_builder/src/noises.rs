//! The set's mechanical noises: the source's hammer-release noise of each kept key and its
//! pedal-down and pedal-up noises, read where the source's SFZ says they play, cut to a short
//! mono file each (onset on the pre-roll, tail trimmed where it has died away, a short fade),
//! peak-normalised with the gain stored. The gain carries the level the SFZ plays the noise at
//! (its `volume`, with its Mechanics controller at maximum), so the engine's Mechanics 1 is
//! that level. A set can also borrow another set's noises at a lower level (the electric).

use crate::cut::{onset_frame, pre_roll_frames};
use crate::encode::{encode, Codec};
use crate::measure::normalise_peak;
use crate::set::decode_file;
use decibel::db_to_gain;
use piano_core::manifest::{Manifest, NoiseSample, Noises, ReleaseNoise};
use std::path::{Path, PathBuf};

/// A noise is cut where its 10 ms rms has fallen this far under its loudest 10 ms.
const TAIL_DB: f32 = -50.0;
const WINDOW_SECS: f32 = 0.01;
/// No noise is kept longer than this (the pedal-down file is 6 s of mostly low-level ring).
const MAX_SECS: f32 = 1.5;
/// The last of a cut noise fades out over this, so the cut never clicks.
const FADE_SECS: f32 = 0.02;
/// A noise whose cut has less rms than this, as recorded, is a failed take (the Knight's F0
/// release is at -75 dBFS, its quietest real ones at -70): it is left out, and the engine
/// plays the nearest recorded key's noise there.
pub const SILENT_DB: f32 = -72.0;
/// What the electric set's borrowed noises are lowered by (the plan's Q4).
pub const BORROWED_DB: f32 = -6.0;

/// One source file the SFZ plays as a noise, with the level it plays it at.
#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    pub file: String,
    pub db: f32,
}

/// What the SFZ says about the noises.
#[derive(Debug, Default, PartialEq)]
pub struct Regions {
    /// The key and the file its release triggers.
    pub release: Vec<(u8, Region)>,
    pub pedal_down: Vec<Region>,
    pub pedal_up: Vec<Region>,
    /// The share of a file's peak where its strike starts, for a source the flux detector
    /// misplaces (`cut::onset_frame`).
    pub onset: Option<f32>,
}

impl Regions {
    /// The release noises `release_db` and the pedal noises `pedal_db` louder: a source's noises
    /// voiced against another source's notes.
    pub fn voice(&mut self, release_db: f32, pedal_db: f32) {
        for (_, region) in &mut self.release {
            region.db += release_db;
        }
        for region in self.pedal_down.iter_mut().chain(&mut self.pedal_up) {
            region.db += pedal_db;
        }
    }
}

fn file_of(sample: &str) -> &str {
    sample.rsplit(['/', '\\']).next().unwrap_or_default()
}

fn kind_of(file: &str) -> Option<char> {
    let stem = Path::new(file).file_stem()?.to_str()?;
    let digits = |rest: &str| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    if stem.strip_prefix("rel").is_some_and(digits) {
        Some('r')
    } else if stem.strip_prefix("pedalD").is_some_and(digits) {
        Some('d')
    } else if stem.strip_prefix("pedalU").is_some_and(digits) {
        Some('u')
    } else {
        None
    }
}

/// The noise regions of the SFZ: `rel<n>` files that play on the release of exactly one key
/// without following the key's pitch, and the `pedalD<n>`/`pedalU<n>` takes. The level is the
/// region's own volume at every header level; the controller that scales it (the SFZ's
/// Hammer/Pedal Noise knob) is taken at its loudest.
pub fn read_regions(sfz_path: &Path) -> Result<Regions, String> {
    let sfz = sfz::parse_file(sfz_path).map_err(|e| format!("SFZ {}: {e}", sfz_path.display()))?;
    let mut out = Regions::default();
    for region in &sfz.regions {
        let file = file_of(&region.sample);
        let Some(kind) = kind_of(file) else { continue };
        let here = Region {
            file: file.to_string(),
            db: region.gain_db(),
        };
        match kind {
            'r' => {
                let key = match (region.lokey, region.hikey) {
                    (Some(lo), Some(hi)) if lo == hi && (0..128).contains(&lo) => lo as u8,
                    _ => {
                        return Err(format!(
                            "SFZ {}: {file} is not played by exactly one key",
                            sfz_path.display()
                        ))
                    }
                };
                use sfz::Trigger::{Release, ReleaseKey};
                if !matches!(region.trigger, Release | ReleaseKey) || region.pitch_keytrack != 0.0 {
                    return Err(format!(
                        "SFZ {}: {file} is not a release trigger without pitch tracking: the \
                         engine plays a release noise as it is",
                        sfz_path.display()
                    ));
                }
                out.release.push((key, here));
            }
            'd' => out.pedal_down.push(here),
            _ => out.pedal_up.push(here),
        }
    }
    out.release.sort_by_key(|(key, _)| *key);
    Ok(out)
}

/// The noise cut for storing: onset 2 ms in, the tail trimmed, the end faded.
pub fn cut_noise(mono: &[f32], rate: u32, share: Option<f32>) -> Result<Vec<f32>, String> {
    let onset = onset_frame(mono, 1, rate, share).ok_or("no onset found: the noise is silent")?;
    let pre = pre_roll_frames(rate);
    let (pad, start) = (pre.saturating_sub(onset), onset.saturating_sub(pre));
    let window = ((WINDOW_SECS * rate as f32) as usize).max(1);
    let body = &mono[start..];
    let rms: Vec<f32> = body
        .chunks(window)
        .map(|w| (w.iter().map(|s| s * s).sum::<f32>() / w.len() as f32).sqrt())
        .collect();
    let loudest = rms.iter().copied().fold(0.0f32, f32::max);
    let floor = loudest * db_to_gain(TAIL_DB);
    let last = rms.iter().rposition(|&r| r >= floor).unwrap_or(0);
    let kept = ((last + 1) * window)
        .min((MAX_SECS * rate as f32) as usize)
        .min(body.len());
    let mut out = vec![0.0; pad];
    out.extend_from_slice(&body[..kept]);
    let fade = ((FADE_SECS * rate as f32) as usize)
        .min(out.len() / 2)
        .max(1);
    let n = out.len();
    for k in 0..fade {
        let g = 0.5 - 0.5 * (std::f32::consts::PI * (k + 1) as f32 / (fade + 1) as f32).cos();
        out[n - 1 - k] *= g;
    }
    Ok(out)
}

/// The noise files of a source with no SFZ, found by name: `release` is a path pattern relative
/// to `base` (`Releases/rel_{note}.wav`, as `select::parse_named_file` reads it), the pedal
/// takes every audio file of a folder (none where a source has no pedal folder). Each plays at
/// the level it was recorded at.
pub fn regions_from_files(
    base: &Path,
    release: &str,
    octave_offset: i32,
    pedal_down_dir: Option<&str>,
    pedal_up_dir: Option<&str>,
) -> Result<Regions, String> {
    let (dir, pattern) = release.rsplit_once('/').unwrap_or((".", release));
    let listing = |dir: &str| -> Result<Vec<String>, String> {
        let at = base.join(dir);
        let mut names: Vec<String> = std::fs::read_dir(&at)
            .map_err(|e| format!("noise folder {}: {e}", at.display()))?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| audio_decode::has_audio_extension(Path::new(n)))
            .collect();
        names.sort();
        Ok(names)
    };
    let region = |dir: &str, name: String| Region {
        file: format!("{dir}/{name}"),
        db: 0.0,
    };
    let mut out = Regions::default();
    for name in listing(dir)? {
        if let Some((key, None)) = crate::select::parse_named_file(pattern, octave_offset, &name) {
            out.release.push((key, region(dir, name)));
        }
    }
    out.release.sort_by_key(|(key, _)| *key);
    let takes = |folder: Option<&str>| -> Result<Vec<Region>, String> {
        let Some(folder) = folder else {
            return Ok(Vec::new());
        };
        Ok(listing(folder)?
            .into_iter()
            .map(|n| region(folder, n))
            .collect())
    };
    out.pedal_down = takes(pedal_down_dir)?;
    out.pedal_up = takes(pedal_up_dir)?;
    Ok(out)
}

/// What building the noises from a source gave.
pub struct Built {
    pub noises: Noises,
    /// One line per thing worth knowing (the levels, what was cut).
    pub log: Vec<String>,
}

/// Cuts, normalises and writes one noise file; returns its manifest entry, or `None` for a take
/// quieter than `SILENT_DB`.
fn write_one(
    region: &Region,
    notes_dir: &Path,
    stem: &Path,
    codec: Codec,
    rate: u32,
    share: Option<f32>,
    log: &mut Vec<String>,
) -> Result<Option<NoiseSample>, String> {
    let path = notes_dir.join(&region.file);
    let d = decode_file(&path, Some(rate))?;
    let mono = onsets::mono_of(&d.samples, usize::from(d.channels));
    let mut cut = cut_noise(&mono, rate, share).map_err(|e| format!("{}: {e}", path.display()))?;
    let rms_db =
        10.0 * (cut.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / cut.len() as f64).log10();
    if rms_db < f64::from(SILENT_DB) {
        log.push(format!(
            "{}: left out, rms {rms_db:.1} dBFS as recorded is under {SILENT_DB} dBFS",
            region.file
        ));
        return Ok(None);
    }
    let restore = normalise_peak(&mut cut).map_err(|e| format!("{}: {e}", path.display()))?;
    let file = encode(stem, codec, 1, rate, &cut)?;
    log.push(format!(
        "{}: {:.2} s kept, rms {rms_db:.1} dBFS as recorded, played at {:+.1} dB",
        region.file,
        cut.len() as f32 / rate as f32,
        region.db
    ));
    Ok(Some(NoiseSample {
        file,
        frames: cut.len() as u64,
        gain: restore * db_to_gain(region.db),
    }))
}

/// Builds the set's noises into `out` from the source's noise regions (`from` names where they
/// were read, for an error): a release noise for each of
/// `keys` (an error naming the key where the SFZ has none) and the pedal takes as they are.
/// `None` where the SFZ has no noise region at all.
pub fn build(
    regions: &Regions,
    from: &str,
    notes_dir: &Path,
    keys: &[u8],
    out: &Path,
    codec: Codec,
    rate: u32,
) -> Result<Option<Built>, String> {
    if regions.release.is_empty() && regions.pedal_down.is_empty() && regions.pedal_up.is_empty() {
        return Ok(None);
    }
    let mut log = Vec::new();
    let mut release = Vec::new();
    let share = regions.onset;
    for &key in keys {
        let (_, region) = regions
            .release
            .iter()
            .find(|(k, _)| *k == key)
            .ok_or(format!("{from}: no release noise for key {key}"))?;
        let stem = out.join(format!("n_rel{key:03}"));
        let sample = write_one(region, notes_dir, &stem, codec, rate, share, &mut log)?;
        release.extend(sample.map(|sample| ReleaseNoise { midi: key, sample }));
    }
    let mut takes = |regions: &[Region], name: &str| {
        regions
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let stem = out.join(format!("n_{name}{}", i + 1));
                write_one(r, notes_dir, &stem, codec, rate, share, &mut log)
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|takes| takes.into_iter().flatten().collect::<Vec<_>>())
    };
    let pedal_down = takes(&regions.pedal_down, "down")?;
    let pedal_up = takes(&regions.pedal_up, "up")?;
    Ok(Some(Built {
        noises: Noises {
            sample_rate: rate,
            release,
            pedal_down,
            pedal_up,
        },
        log,
    }))
}

/// Another set's noises as this set's own: its files copied into `out` and every gain lowered by
/// `db`, so the set stays self-contained.
pub fn borrow(from: &Path, out: &Path, db: f32) -> Result<Noises, String> {
    let manifest = Manifest::read(&from.join("manifest.json"))?;
    let mut noises = manifest.noises.ok_or(format!(
        "--borrow-noises {}: that set has no noises",
        from.display()
    ))?;
    let factor = db_to_gain(db);
    let copy = |s: &mut NoiseSample| -> Result<(), String> {
        let to: PathBuf = out.join(&s.file);
        std::fs::copy(from.join(&s.file), &to).map_err(|e| format!("{}: {e}", to.display()))?;
        s.gain *= factor;
        Ok(())
    };
    for r in &mut noises.release {
        copy(&mut r.sample)?;
    }
    for s in noises.pedal_down.iter_mut().chain(&mut noises.pedal_up) {
        copy(s)?;
    }
    Ok(noises)
}
