//! The mda ePiano source: Paul Kellett's sample array (`mdaEPianoData.h`, MIT) and the keygroup
//! table of `PluginProcessor.cpp`, read into one 32 kHz mono file per (root, layer).
//!
//! How mda plays it, which the manifest carries over:
//! - 11 roots, each with 3 keygroups for velocity up to 48, up to 80 and above; keygroups 28
//!   and 31 are copies of 27 and 30, so the top two roots have two real samples and their
//!   middle layer points at the low layer's file.
//! - A sample plays from `pos` to `end - 1`, then wraps back by `loop` frames: the loop is
//!   `end - loop .. end`. mda cross-fades 50 frames of the loop's end into the frames one loop
//!   earlier when it loads (for groups 0..27 only); the files hold the array's raw data and the
//!   engine's load-time cross-fade does that.
//! - The note decays by one exponential per sample, `exp(-1/rate * exp(-1 + 0.03 n - 2 d))`
//!   with `n` the key (at least 44) and `d` the Decay setting, so a single time constant
//!   `exp(1 - 0.03 n + 2 d)` seconds: `a = 1` in the manifest, both constants alike.
//! - mda's own tuning offsets (Fine, Random) are 0 by default, so the cents come from measuring.

use crate::cli::Args;
use crate::cut::{level_db, pre_roll_frames};
use crate::encode::encode;
use crate::loops::{decorrelation, mismatch};
use crate::measure::{normalise_peak, root_cents, Cents};
use crate::noises;
use piano_core::balance::write_balanced;
use piano_core::manifest::{Decay, Layer, LoopPoints, Manifest, Root, Sample, SetKind, VERSION};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The rate mda's samples were recorded at.
const SOURCE_RATE: u32 = 32_000;
/// mda's Decay setting as it ships (50 %).
const DEFAULT_DECAY: f32 = 0.5;
/// mda stops lengthening the decay below this key.
const LOWEST_DECAY_KEY: u8 = 44;
/// The seam is judged on this much signal before the loop's start and before its end.
const SEAM_COMPARE_SECS: f32 = 0.4;
/// The layer count the keygroup table gives every root.
const LAYERS: usize = 3;

/// A root's key range: `root` is the sampled key, `high` the highest key it serves.
#[derive(Deserialize)]
pub struct Key {
    pub root: u8,
    pub high: u8,
}

/// One keygroup: frames `pos..end` of the array, looping the last `loop_len` of them.
#[derive(Deserialize)]
pub struct Group {
    pub pos: usize,
    pub end: usize,
    pub loop_len: usize,
}

/// The identity of the header and mda's keygroup table, as `sources.json` pins them.
#[derive(Deserialize)]
pub struct Table {
    /// The header's name inside the source folder.
    pub header: String,
    pub header_sha256: String,
    /// The upstream commit of mda-plugins-juce the header and the table were read at.
    pub upstream_commit: String,
    /// Velocities above these switch to the next layer.
    pub switches: Vec<u8>,
    pub keys: Vec<Key>,
    /// `LAYERS` per key, in key order, low layer first.
    pub groups: Vec<Group>,
}

/// The 16-bit values of the header's `epianoData` array.
pub fn parse_header(text: &str) -> Result<Vec<i16>, String> {
    let open = text
        .find("epianoData")
        .and_then(|at| text[at..].find('{').map(|b| at + b))
        .ok_or("the header has no `epianoData[] = {` array")?;
    let body = &text[open + 1..];
    let close = body
        .find('}')
        .ok_or("the header's array is truncated: no closing brace")?;
    body[..close]
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .enumerate()
        .map(|(i, t)| {
            t.parse::<i16>()
                .map_err(|_| format!("array entry {i} (`{t}`) is not a 16-bit integer"))
        })
        .collect()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Table {
    /// Checks the table's shape against an array of `len` samples.
    pub fn check(&self, len: usize) -> Result<(), String> {
        if self.groups.len() != self.keys.len() * LAYERS {
            return Err(format!(
                "mda table: {} keygroups for {} roots (need {LAYERS} each)",
                self.groups.len(),
                self.keys.len()
            ));
        }
        if self.switches.len() != LAYERS - 1 || !self.switches.windows(2).all(|w| w[0] < w[1]) {
            return Err("mda table: `switches` must be two ascending velocities".into());
        }
        if self.switches[0] == 0 || self.switches[LAYERS - 2] >= 127 {
            return Err("mda table: `switches` must lie within 1..127".into());
        }
        for (i, pair) in self.keys.windows(2).enumerate() {
            if pair[0].root >= pair[1].root {
                return Err(format!("mda table: root {} does not ascend", i + 1));
            }
        }
        if let Some(k) = self.keys.iter().find(|k| k.high < k.root) {
            return Err(format!("mda table: root {} has a lower high key", k.root));
        }
        for (i, g) in self.groups.iter().enumerate() {
            if g.pos >= g.end || g.loop_len == 0 || g.loop_len >= g.end - g.pos {
                return Err(format!(
                    "mda table: keygroup {i} has pos {}, end {}, loop {}: need pos < end and 0 < loop < end - pos",
                    g.pos, g.end, g.loop_len
                ));
            }
            if g.end > len {
                return Err(format!(
                    "keygroup {i} ends at {}, past the header's {len} samples: the header is not the one the table was read from",
                    g.end
                ));
            }
        }
        Ok(())
    }

    /// The first group that holds the same samples as group `i` (itself unless a ghost).
    pub fn original_of(&self, i: usize) -> usize {
        let g = &self.groups[i];
        self.groups.iter().position(|o| o.pos == g.pos).unwrap_or(i)
    }

    /// The MIDI velocity each layer stands for: the middle of its range, rounded up.
    fn velocity_centres(&self) -> Vec<u8> {
        let mut low = 1;
        let highs = self.switches.iter().copied().chain([127]);
        highs
            .map(|high| {
                let centre = (u16::from(low) + u16::from(high)).div_ceil(2) as u8;
                low = high + 1;
                centre
            })
            .collect()
    }
}

/// mda's one time constant for the key `midi` at its default Decay, in seconds.
fn decay_secs(midi: u8) -> f32 {
    (1.0 - 0.03 * f32::from(midi.max(LOWEST_DECAY_KEY)) + 2.0 * DEFAULT_DECAY).exp()
}

/// How far the loop's seam is from seamless (`LoopPoints::seam_mismatch`), judged on the signal
/// before the loop's end against the signal before its start.
fn seam_mismatch(data: &[f32], pre: usize, lp: (usize, usize)) -> f32 {
    let (start, end) = lp;
    let window = ((SEAM_COMPARE_SECS * SOURCE_RATE as f32) as usize).min(start - pre);
    mismatch(decorrelation(
        &data[end - window..end],
        &data[start - window..start],
    )) as f32
}

/// Builds the electric set into `args.out`: one file per distinct keygroup, the ghosts shared.
pub fn build(args: &Args, name: String, table: &Table) -> Result<(Manifest, Vec<String>), String> {
    if args.layers.is_some() {
        return Err(format!(
            "--layers: the mda ePiano set fixes its {LAYERS} layers (mda's velocity switches at {} and {})",
            table.switches[0], table.switches[1]
        ));
    }
    if args.length.is_some() {
        return Err("--length: the mda ePiano samples are whole, 0.07-0.6 s with a loop, and keep their own length".into());
    }
    let path = args.source.join(&table.header);
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let sha = sha256_hex(&bytes);
    if sha != table.header_sha256 {
        return Err(format!(
            "{}: sha256 {sha} is not the pinned {} (upstream commit {})",
            path.display(),
            table.header_sha256,
            table.upstream_commit
        ));
    }
    let array = parse_header(&String::from_utf8_lossy(&bytes))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    table.check(array.len())?;
    std::fs::create_dir_all(&args.out).map_err(|e| format!("{}: {e}", args.out.display()))?;

    let pre = pre_roll_frames(SOURCE_RATE);
    let centres = table.velocity_centres();
    let mut log = Vec::new();
    // Per group: its sample and the tuning read off it; a ghost reuses its original's.
    let mut done: Vec<Option<(Sample, Option<f32>)>> = vec![None; table.groups.len()];
    let mut level_sums = [0.0f32; LAYERS];
    let mut roots = Vec::new();
    for (k, key) in table.keys.iter().enumerate() {
        let (mut samples, mut readings) = (Vec::new(), Vec::new());
        for (layer, level_sum) in level_sums.iter_mut().enumerate() {
            let g = table.original_of(k * LAYERS + layer);
            let group = &table.groups[g];
            let raw: Vec<f32> = array[group.pos..group.end]
                .iter()
                .map(|&s| f32::from(s) / 32768.0)
                .collect();
            *level_sum += level_db(&raw, 1, SOURCE_RATE, None)
                .map_err(|e| format!("keygroup {}: {e}", k * LAYERS + layer))?;
            if done[g].is_none() {
                let label = format!("m{:03}_l{layer}", key.root);
                let mut data = vec![0.0; pre];
                data.extend_from_slice(&raw);
                let lp_at = (pre + raw.len() - group.loop_len, pre + raw.len());
                let loop_points = LoopPoints {
                    start: lp_at.0 as u64,
                    end: lp_at.1 as u64,
                    seam_mismatch: seam_mismatch(&data, pre, lp_at),
                };
                let gain = normalise_peak(&mut data).map_err(|e| format!("{label}: {e}"))?;
                let file = encode(&args.out.join(&label), args.codec, 1, SOURCE_RATE, &data)?;
                let back = audio_decode::decode_mono_or_stereo(&args.out.join(&file))
                    .map_err(|e| format!("{label}: {e}"))?;
                let tau = decay_secs(key.root);
                let cents = match root_cents(&back.samples, SOURCE_RATE, key.root) {
                    Cents::Measured(c) => Some(c),
                    Cents::Unmeasured(c) => {
                        log.push(format!("{label}: tuning read {c:?}, not stored"));
                        None
                    }
                };
                let sample = Sample::new(
                    file,
                    data.len() as u64,
                    gain,
                    Some(loop_points),
                    Some(Decay {
                        a: 1.0,
                        tau1_secs: tau,
                        tau2_secs: tau,
                        from_strike: true,
                    }),
                );
                done[g] = Some((sample, cents));
            }
            let (sample, cents) = done[g].clone().expect("the group was built above");
            // A ghost's tuning is its original's one reading, counted once.
            if g == k * LAYERS + layer {
                readings.extend(cents);
            }
            samples.push(sample);
        }
        readings.sort_by(f32::total_cmp);
        roots.push(Root {
            midi: key.root,
            cents: readings
                .get(readings.len().saturating_sub(1) / 2)
                .copied()
                .unwrap_or(0.0),
            settled: None,
            samples,
        });
    }
    let mut manifest = Manifest {
        version: VERSION,
        name,
        kind: SetKind::Electric,
        sample_rate: SOURCE_RATE,
        channels: 1,
        codec: args.codec.name().to_string(),
        pre_roll_frames: pre as u32,
        layers: centres
            .iter()
            .zip(level_sums)
            .enumerate()
            .map(|(i, (&velocity_centre, sum))| Layer {
                source_layer: i as u32,
                level_db: sum / table.keys.len() as f32,
                velocity_centre,
            })
            .collect(),
        roots,
        noises: args
            .borrow_noises
            .as_deref()
            .map(|from| noises::borrow(from, &args.out, noises::BORROWED_DB))
            .transpose()?,
    };
    write_balanced(&args.out, &mut manifest)?;
    Ok((manifest, log))
}
