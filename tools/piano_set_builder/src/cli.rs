//! The command line, by hand, and the two checks on its paths.

use crate::cut::Length;
use crate::encode::{parse_codec, Codec};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: piano_set_builder --source <dir> --out <dir> \
[--layers 1|2|3|4|5] [--root-step N] [--length short|medium|long] [--codec vorbis:q6|vorbis:q8|flac|wav] \
[--borrow-noises <set dir>] [--noise-source <source dir>] [--allow-in-repo]";

const DEFAULT_LAYERS: usize = 4;
const DEFAULT_LENGTH: Length = Length::Medium;

#[derive(Debug)]
pub struct Args {
    pub source: PathBuf,
    pub out: PathBuf,
    /// As given: a source that fixes its layers or its note lengths refuses the option.
    pub layers: Option<usize>,
    pub length: Option<Length>,
    pub codec: Codec,
    /// Keeps every Nth of the source's roots, counting up from its lowest (3 gives a minor
    /// third: the grand's spacing out of a source with every key).
    pub root_step: Option<u8>,
    /// A built set whose mechanical noises this build copies at 6 dB lower (a source with no
    /// noises of its own: the electric).
    pub borrow_noises: Option<PathBuf>,
    /// Another source folder (named in `sources.json`) whose noise files this build uses: the
    /// upright's notes come from one library, its key and pedal noises from another.
    pub noise_source: Option<PathBuf>,
    /// Lets `out` lie inside a git repository.
    pub allow_in_repo: bool,
}

impl Args {
    pub fn layers(&self) -> usize {
        self.layers.unwrap_or(DEFAULT_LAYERS)
    }

    pub fn length(&self) -> Length {
        self.length.unwrap_or(DEFAULT_LENGTH)
    }
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let (mut source, mut out) = (None, None);
    let (mut layers, mut length, mut codec) = (None, None, Codec::Vorbis(0.6));
    let (mut allow_in_repo, mut root_step) = (false, None);
    let (mut borrow_noises, mut noise_source) = (None, None);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        if flag == "--allow-in-repo" {
            allow_in_repo = true;
            continue;
        }
        let value = it.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--source" => source = Some(PathBuf::from(value)),
            "--out" => out = Some(PathBuf::from(value)),
            "--layers" => {
                layers = match value.as_str() {
                    "1" => Some(1),
                    "2" => Some(2),
                    "3" => Some(3),
                    "4" => Some(4),
                    "5" => Some(5),
                    _ => return Err(format!("--layers {value}: expected 1, 2, 3, 4 or 5")),
                }
            }
            "--length" => {
                length = match value.as_str() {
                    "short" => Some(Length::Short),
                    "medium" => Some(Length::Medium),
                    "long" => Some(Length::Long),
                    _ => return Err(format!("--length {value}: expected short, medium or long")),
                }
            }
            "--root-step" => {
                root_step = Some(value.parse::<u8>().ok().filter(|n| *n > 0).ok_or(format!(
                    "--root-step {value}: expected a number from 1 to 255"
                ))?)
            }
            "--codec" => codec = parse_codec(value)?,
            "--borrow-noises" => borrow_noises = Some(PathBuf::from(value)),
            "--noise-source" => noise_source = Some(PathBuf::from(value)),
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(Args {
        source: source.ok_or("--source <dir> is required")?,
        out: out.ok_or("--out <dir> is required: the tool has no default folder")?,
        layers,
        length,
        codec,
        root_step,
        borrow_noises,
        noise_source,
        allow_in_repo,
    })
}

pub fn check_source(source: &Path) -> Result<(), String> {
    if source.is_dir() {
        Ok(())
    } else {
        Err(format!("--source {}: not a folder", source.display()))
    }
}

/// Refuses an `out` inside a git repository (the nearest existing ancestor or any above it
/// holds `.git`) unless `allow_in_repo`.
pub fn check_out(out: &Path, allow_in_repo: bool) -> Result<(), String> {
    if allow_in_repo {
        return Ok(());
    }
    let absolute = std::env::current_dir()
        .map_err(|e| e.to_string())?
        .join(out);
    let existing = absolute
        .ancestors()
        .find(|a| a.exists())
        .unwrap_or(&absolute);
    let existing = existing
        .canonicalize()
        .map_err(|e| format!("{}: {e}", out.display()))?;
    match existing.ancestors().find(|a| a.join(".git").exists()) {
        Some(repo) => Err(format!(
            "--out {} is inside the repository {}; pass --allow-in-repo to write there",
            out.display(),
            repo.display()
        )),
        None => Ok(()),
    }
}
